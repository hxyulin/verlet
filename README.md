<div align="center">

<img src="docs/assets/verlet.svg" width="64" height="64" alt="Verlet logo" />

# Verlet

**Watch live signals, tune firmware and replay recordings from embedded devices.**

[![Release](https://img.shields.io/github/v/release/hxyulin/verlet?include_prereleases&style=flat-square&label=download)](#install)
[![Platforms](https://img.shields.io/badge/Linux%20%7C%20macOS%20%7C%20Windows-555555?style=flat-square)](docs/install.md)
[![License](https://img.shields.io/badge/License-MIT%20%2F%20Apache--2.0-blue?style=flat-square)](#license)

[Try the browser demo](https://hxyulin.github.io/verlet/app/#example) · [Watch the trailer](https://hxyulin.github.io/verlet/#tour) · [Install](#install) · [Documentation](https://hxyulin.github.io/verlet/docs/)

</div>

<picture>
  <source media="(prefers-color-scheme: light)" srcset="docs/assets/tuning-light.png">
  <img src="docs/assets/tuning-dark.png" alt="Verlet compares the simulated motor’s speed in blue with the requested speed in teal and a previous run in gray.">
</picture>

*The [motor tuning demo](docs/parameter-tuning.md#compare-with-a-pinned-trial) in the development build. The gray trace shows how far the motor overshot its target before the gain changed.*

## Install

[Verlet v0.1.0-alpha.2](https://github.com/hxyulin/verlet/releases/tag/v0.1.0-alpha.2) includes the motor demo.
You can try it without a board or a Rust toolchain.

| Computer | Download | Launch |
| --- | --- | --- |
| [macOS](docs/install.md#macos) | [Apple silicon DMG](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-macOS-aarch64.dmg) · [Intel DMG](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-macOS-x86_64.dmg) | Drag **Verlet.app** to Applications and open it there. |
| [Windows x64](docs/install.md#windows) | [Portable EXE](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-Windows-x86_64.exe) | Save the file and double-click it. |
| [Linux x86-64](docs/install.md#linux) | [AppImage](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-Linux-x86_64.AppImage) · [Debian package](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/verlet-desktop_0.1.0-alpha.2_amd64.deb) | Make the AppImage executable or install the package. |

[Installation guide](https://hxyulin.github.io/verlet/docs/install.html) · [Verify a download](docs/release.md#verify-a-download) · [CLI and daemon ZIPs](docs/install.md#install-the-cli)

## Quick start

1. Choose **Start guide** to plot the simulated motor’s speed and compare it with the target.
2. From **Home**, choose **Try demo**. Drag a signal onto a chart and Shift-drag to measure an interval.
3. Choose **Record**, save a new file and select **Stop** after a few seconds. Choose **Open replay** to review it.

### Watch from a terminal

On macOS and Windows, open **Settings → Command line…** and choose **Install command**.
For a terminal-only setup, extract the [host ZIP](docs/install.md#install-the-cli)
or install the prebuilt CLI with [cargo-binstall](https://github.com/cargo-bins/cargo-binstall).

```sh
cargo binstall verlet --version 0.1.0-alpha.2
```

Open a new terminal and print five speed readings in radians per second.

```sh
verlet --mock watch motor.state --select speed --count 5
```

Add `--jsonl` for one JSON record per line.

### Connect a board

Plug in your debug probe, choose **+ → Connect a board…** and select the probe and chip.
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
