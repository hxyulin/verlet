# Install Verlet

[Try the browser demo](https://hxyulin.github.io/verlet/app/#example) to explore
a recording without a board or an installation. For live debugging, download
the desktop app or use the CLI.

## Download the desktop app

The [published alpha](https://github.com/hxyulin/verlet/releases/tag/v0.1.0-alpha)
includes the desktop, CLI, daemon and a demo workspace in one ZIP. No Rust
toolchain is required. Choose the computer running Verlet, even if your
firmware runs on a different processor.

| Computer | Download | After extracting the ZIP |
| --- | --- | --- |
| macOS, Apple silicon | [Mac ARM64](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-aarch64-apple-darwin.zip) | Run `./verlet-desktop` in Terminal. |
| macOS, Intel | [Mac x64](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-x86_64-apple-darwin.zip) | Run `./verlet-desktop` in Terminal. |
| Windows, x64 | [Windows x64](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-x86_64-pc-windows-msvc.zip) | Choose **Extract all**, then open `verlet-desktop.exe`. |
| Linux, x86-64 | [Linux x64](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/verlet-0.1.0-alpha-x86_64-unknown-linux-gnu.zip) | Run `./verlet-desktop` in a graphical session. |

Check the file against [SHA256SUMS](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha/SHA256SUMS)
before opening it. This first alpha predates release signing. macOS and
Windows may block the executables. If your computer requires a signed app,
use the browser demo or [build from source](guide.md#plot-the-demo-on-desktop).

The first alpha opens a live demo automatically. The rest of this guide
covers the development build.
[Standalone desktop packages](release.md#desktop-downloads), Settings and
the [in-app CLI installer](desktop-cli.md) are coming in the next alpha.
On macOS, the next alpha will also include a DMG with an Applications shortcut.

## Try the next alpha build

On first launch, choose **Start guide** to
[plot the speed of a simulated motor](desktop-startup.md#guided-motor-demo).
You can also choose **Skip to Home** and drag **pi-gain-step.mcap** onto
the window to replay a recording. The development ZIP includes that file,
**START-HERE.txt** and the [agent skill](agent-onboarding.md).

Run `verlet doctor` to check which CLI you started, whether it includes
the browser viewer and which sessions and tabs are shared. The first
published alpha predates this command.

## Test the CLI without a board

Open a terminal in the extracted folder. On macOS and Linux run

```sh
./verlet --mock watch motor.state --select speed --count 5
```

In Windows PowerShell run

```powershell
.\verlet.exe --mock watch motor.state --select speed --count 5
```

You should see five speed samples. To run `verlet` from any directory, put
the folder on PATH or install the CLI separately. Choose one installation
to avoid picking up an older command.

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall) installed,
get the prebuilt CLI with the [CMSIS-DAP optimizations](probe-rs.md#driver-source).

```sh
cargo binstall verlet --version 0.1.0-alpha
```

To compile from crates.io with upstream probe-rs, use

```sh
cargo install verlet --version 0.1.0-alpha --locked --features mock
```

## Next steps

- [Connect a board](desktop.md#connect-a-board) with a debug probe and your firmware ELF.
- [Record and replay](guide.md#record-and-replay) a short capture.
- [Set up an agent](agent-onboarding.md) to inspect a running session.
- [Declare signals](firmware-sdk.md) in Rust firmware.
