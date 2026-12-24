<div align="center">

<img src="docs/assets/verlet.svg" width="64" height="64" alt="Verlet logo" />

# Verlet

**Watch live signals, tune firmware and replay recordings from embedded devices.**

[![Release](https://img.shields.io/github/v/release/hxyulin/verlet?include_prereleases&style=flat-square&label=download)](#install)
[![Platforms](https://img.shields.io/badge/Linux%20%7C%20macOS%20%7C%20Windows-555555?style=flat-square)](docs/install.md)
[![License](https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](#license)

[Try the browser demo](https://hxyulin.github.io/verlet/app/#example) · [Watch the trailer](https://hxyulin.github.io/verlet/#tour) · [Install](#install) · [User guide](https://hxyulin.github.io/verlet/docs/)

</div>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/tuning-light.png">
  <img src="docs/assets/tuning-dark.png" alt="Verlet compares the simulated motor’s speed in blue with the requested speed in teal and a previous run in gray.">
</picture>

*The [motor tuning demo](docs/parameter-tuning.md#compare-with-a-pinned-trial) in the development build. The gray trace shows how far the motor overshot its target before the gain changed.*

## Install

The [current alpha](https://github.com/hxyulin/verlet/releases/tag/v0.1.0-alpha) includes
the desktop app, CLI and a simulated motor. Download the ZIP for your computer
and extract it. You can try the demo without a board or a Rust toolchain.

| Computer | Download | Launch from the extracted folder |
| --- | --- | --- |
| macOS | [Apple silicon](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-aarch64-apple-darwin.zip) · [Intel](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-x86_64-apple-darwin.zip) | Run `./verlet-desktop` in Terminal |
| Windows | [x64](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-x86_64-pc-windows-msvc.zip) | Open `verlet-desktop.exe` |
| Linux | [x64](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-x86_64-unknown-linux-gnu.zip) | Run `./verlet-desktop` |

See the [installation guide](docs/install.md) for checksums, unsigned app warnings
and CLI-only installs. To try the version pictured above, [run the desktop app from source](docs/guide.md#plot-the-demo-on-desktop).

## Quick start

The published alpha opens the live motor demo automatically.

1. Hover over the speed plot to read a sample. **Freeze** holds the plot while the **Latest** column keeps updating.
2. Shift-drag across the plot to measure an interval. Choose **Live** to follow the motor again.
3. Choose **Record**, save to a new file and select **Stop** after a few seconds. Use **Open MCAP** to replay the run.

### Watch from a terminal

Run this in the extracted folder to print five motor speed readings in radians per second.

```sh
./verlet --mock watch motor.state --select speed --count 5
```

In PowerShell, use `.\verlet.exe` in place of `./verlet`. Add `--jsonl` for one JSON record per line.

### Connect a board

Plug in your debug probe, choose **Connect** and select the probe and chip.
Open the ELF you flashed, find a variable and choose **Plot**.
Use the [board guide](docs/desktop.md#connect-a-board) for setup and
[attachment options](docs/probe-rs.md) before switching to Debug mode, which can halt the processor.

## Documentation

The [manual](https://hxyulin.github.io/verlet/docs/) follows the development build.

- [Arrange charts](docs/desktop.md#arrange-charts) and [write formulas](docs/derived-signals.md)
- [Record and replay signals](docs/desktop.md#record-and-replay) or [compare tuning runs](docs/desktop.md#compare-recorded-trials)
- [Automate a session with the CLI](docs/guide.md#use-the-cli-from-a-script) or [connect an AI assistant](docs/agent-onboarding.md)
- [Add signals to Rust firmware](docs/firmware-sdk.md) or [use the Rust API](docs/api.md)
- [Contribute to Verlet](CONTRIBUTING.md)

## License

Choose either the [MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE).
