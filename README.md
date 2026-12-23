<div align="center">

<img src="docs/assets/verlet.svg" width="64" height="64" alt="Verlet logo" />

# Verlet

**Real-time debugging and instrumentation for embedded systems**

*Watch typed signals, plot them together and replay the same run offline.*

[![Guide](https://img.shields.io/badge/Docs-Guide-10b981?style=flat-square)](docs/guide.md)
[![Rust toolchain](https://img.shields.io/badge/Rust-1.100.1-orange?style=flat-square&logo=rust&logoColor=white)](rust-toolchain.toml)
[![CI platforms](https://img.shields.io/badge/CI-Linux%20%7C%20macOS%20%7C%20Windows-555555?style=flat-square&logo=githubactions&logoColor=white)](.github/workflows/ci.yml)
[![Recording format](https://img.shields.io/badge/Recording-MCAP-10b981?style=flat-square)](docs/recording.md)
[![License](https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](#license)

[Website](https://hxyulin.github.io/verlet/) · [Open web app](https://hxyulin.github.io/verlet/app/) · [Quick start](#quick-start) · [Hardware](#hardware) · [Documentation](#documentation) · [Contributing](CONTRIBUTING.md)

</div>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/tracking-light.png">
  <img src="docs/assets/tracking-dark.png" alt="Verlet tracking demo with speed error and its 100 ms moving mean on the same chart">
</picture>

## Quick start

Download the [alpha binaries](https://github.com/hxyulin/verlet/releases/tag/v0.1.0-alpha)
and run `verlet-desktop` from the ZIP. This checkout also builds
[desktop downloads](docs/release.md#desktop-downloads) for Linux, Windows and macOS.

To install just the CLI, choose one of these commands.

```sh
# Prebuilt CLI from GitHub
cargo binstall verlet --version 0.1.0-alpha
# Build from crates.io sources
cargo install verlet --version 0.1.0-alpha --locked --features mock
```

**For high-rate CMSIS-DAP watches**, use the GitHub binaries or
[build from Git](docs/probe-rs.md#driver-source). Our probe-rs patch reduces
USB round trips by combining address setup with reads, packing scattered
addresses into one command and keeping independent requests in flight.
The crates.io source build uses upstream probe-rs 0.32.0 without the patch.
From a checkout, run [`cargo run --locked -- diagnostics`](docs/probe-rs.md#probe-diagnostics)
to check the driver. The published alpha predates this command.
See the [DM-MC02 measurements](docs/swd-performance.md).

See the [Rust API](docs/api.md) for the host library and firmware SDK.

### Run the demo from a checkout

Install [Rust with rustup](https://rustup.rs/) and run these commands from the
repository root. The mock target runs locally without a board or probe.

```sh
cargo run --locked -p verlet-desktop --features mock -- docs/examples/tracking.verlet.toml
```

The demo compares a 1 kHz measurement with a 100 Hz reference. Hover to
compare the error with its moving mean. Shift-drag to measure an interval.
Use **Live** to resume following new samples.

To inspect the same target from the CLI, list its capabilities and watch five samples.

```sh
cargo run --locked --features mock -- --mock capabilities
cargo run --locked --features mock -- --mock watch motor.state --select speed --count 5
```

Use `--json` for a single result or `--jsonl` for a stream. To capture a run
and open it in the desktop app, choose a new filename for each recording.

```sh
cargo run --locked --features mock -- --mock record motor.state --rate 100 --count 500 -o run.mcap
cargo run --locked -p verlet-desktop -- run.mcap
```

[Replay a local MCAP in the browser](https://hxyulin.github.io/verlet/app/)
or [try the PI demo](https://hxyulin.github.io/verlet/app/#example).
The [viewer](docs/web.md) keeps your file on your machine. The WebGPU build
in this checkout can overlay signals and measure intervals with two cursors.

## Hardware

Browse [STM32H723VG peripherals](docs/guide.md#browse-peripherals-offline)
from this checkout without a board, probe or firmware image.

```sh
cargo run --locked -- --chip STM32H723VG peripherals USART1
```

The desktop, CLI and Rust API can search Rust and C++ symbols, select fields with
DWARF and read RAM over SWD. Try the included ARM image offline.

```sh
cargo run --locked -- --elf crates/verlet-core/tests/fixtures/elf/app.elf symbols GIMBAL
```

Run `cargo run --locked -p verlet-desktop` and choose
[Connect](docs/desktop.md#connect-a-board). Verlet assumes you trust the
hardware and firmware. Open the ELF you flashed. In **Browser → Symbols**,
check a field and choose **Watch** or **Plot**. You can also enter a typed
RAM address. The [CLI](docs/guide.md#read-and-watch-a-board)
and desktop default to MEM-AP with automatic SWD clock selection.

We tested live reads and recording on an STM32H723VG with a J-Link OB.
Review the [attachment behavior](docs/probe-rs.md) before connecting.
Debug attachment can halt the processor and clear breakpoints.

Read text, raw bytes or `defmt` logs alongside a RAM watch on the same
probe with the [RTT console](docs/guide.md#read-an-rtt-console). The
[desktop Console tab](docs/desktop.md#read-an-rtt-console) can join a CLI session
or open the probe directly. Build from this checkout for RTT support.

For a running attachment, `verlet capabilities --session <id> --map` shows
[signals, consoles, task tracing and diagnostics](docs/guide.md#inspect-a-session-map)
without starting a reader.

For a [raw serial console](docs/guide.md#read-a-raw-serial-console), run
`verlet console --serial /dev/ttyUSB0` or choose **Connect → Serial → Raw console**.
For [typed signals over serial](docs/guide.md#connect-over-serial), the
board supplies a catalog through the Verlet runtime. Build from this
checkout for either mode. The published alpha predates serial support.

## Documentation

| Task | Start here |
| --- | --- |
| Build with Cargo, PolyFW or a custom command, or bring an ELF | [Firmware builds](docs/firmware-builds.md) |
| Flash, reset or inspect a Cortex-M board from a checkout | [Board tools](docs/desktop.md#board-tools) · [Board CLI](docs/board-control.md) · [Debug inspection](docs/debug-inspection.md) |
| Arrange charts, measure signals and inspect a spectrum | [Desktop](docs/desktop.md) · [Workspaces](docs/workspaces.md) |
| Watch a live signal in a local browser or query it from an agent | [Local viewer](docs/serve.md) · [Session MCP](docs/desktop-ipc.md#connect-an-assistant-to-a-daemon-session) |
| Share a probe, tune parameters and record across processes | [Desktop and CLI](docs/desktop.md#share-a-probe-with-the-cli) · [Session guide](docs/guide.md#share-a-session-between-cli-processes) |
| Capture and replay CAN traffic | [Damiao USB2FDCAN](docs/can.md#damiao-usb2fdcan) · [Firmware observers](docs/guide.md#inspect-can-and-can-fd) |
| Use a probe on another machine | [CLI and MCP over SSH](docs/guide.md#use-a-remote-probe-over-ssh) · [Browser tunnel](docs/serve.md#external-access) |
| Tune a simulated PI controller from the desktop, CLI or MCP | [Parameter tuning](docs/parameter-tuning.md) |
| Compare two tuning runs offline | [PI recording walkthrough](docs/desktop.md#compare-recorded-trials) · [Measurements](docs/tuning-experiments.md) |
| Combine signals sampled at different rates | [Formulas](docs/derived-signals.md) · [Time alignment](docs/multi-input-formulas.md) |
| Analyze captures and control the desktop from a script or assistant | [Local CLI and MCP](docs/desktop-ipc.md) |
| Set up an agent and try it on a simulated target | [Agent setup](docs/agent-onboarding.md) · [Verlet skill](skills/verlet/SKILL.md) |
| Automate a capture or replay | [CLI guide](docs/guide.md#use-the-cli-from-a-script) · [MCAP](docs/recording.md) |
| Resolve a firmware variable | [ELF and DWARF](docs/elf.md) · [Manual addresses](docs/guide.md#inspect-a-hardware-layout) |
| Save a tuning baseline, compare values and restore selected changes | [Parameter sets](docs/parameter-sets.md) |
| Publish signals and tune parameters from Rust firmware | [Firmware SDK](docs/firmware-sdk.md) |
| Profile Embassy tasks and replay execution events | [Executor hooks](crates/verlet-embassy/README.md#task-profiling) · [Capture over serial](docs/guide.md#capture-an-embassy-task-trace) · [Task timelines](docs/task-timeline.md) |
| Inspect a transition or joint pose | [States](docs/states.md) · [Experimental model](docs/model.md) |
| Share a session between Rust clients | [Rust examples](docs/guide.md#mock-a-target-in-rust) · [Runtime](docs/runtime.md) |

See the [design index](docs/guide.md#design-and-reference) for the architecture,
capability model and firmware proposals. See [Contributing](CONTRIBUTING.md)
for development setup and checks.

## License

Choose either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE).
