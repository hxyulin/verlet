# Install Verlet

Try the [browser demo](https://hxyulin.github.io/verlet/app/#example) without a board, or install the desktop app to work with live signals.

## Download the desktop app

[Release notes](https://github.com/hxyulin/verlet/releases/tag/v0.1.0-alpha.2) [Verify a download](release.md#verify-a-download)

Choose your **0.1.0-alpha.2** download. The desktop app includes the simulated motor and needs no Rust toolchain.

| Computer | Download |
| --- | --- |
| [Mac with Apple silicon](#macos) | [Apple silicon DMG](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-macOS-aarch64.dmg) |
| [Mac with Intel](#macos) | [Intel DMG](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-macOS-x86_64.dmg) |
| [Windows x64](#windows) | [Portable EXE](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-Windows-x86_64.exe) |
| [Linux x86-64](#linux) | [AppImage](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-Linux-x86_64.AppImage) |
| [Debian or Ubuntu amd64](#debian-and-ubuntu) | [Debian package](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/verlet-desktop_0.1.0-alpha.2_amd64.deb) |

### macOS

Check **Apple menu → About This Mac**. Choose Apple silicon for an Apple M-series
chip or Intel for an Intel processor.

1. Open the DMG and drag **Verlet.app** onto **Applications**.
2. Eject the disk image. Launch **Verlet** from Applications.

Prefer a ZIP? Download the app for [Apple silicon](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-macOS-aarch64.app.zip) or [Intel](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/Verlet-0.1.0-alpha.2-macOS-x86_64.app.zip).
Unzip it and move **Verlet.app** into Applications. Keep one copy so the CLI link
and updates follow the app you use.

This build has an ad hoc signature and no Apple notarization. macOS may block it.

### Windows

Save `Verlet-0.1.0-alpha.2-Windows-x86_64.exe` in a folder you plan to keep.
Double-click it to launch the portable app. There is no installer.
Windows may block the download because the executable has no Authenticode signature.

### Linux

In the folder containing the AppImage, run

```sh
chmod +x Verlet-0.1.0-alpha.2-Linux-x86_64.AppImage
./Verlet-0.1.0-alpha.2-Linux-x86_64.AppImage
```

If FUSE is unavailable, add `--appimage-extract-and-run` to the launch command.
Both Linux packages need a graphical session, a GPU driver and libraries
compatible with Ubuntu 24.04.

### Debian and Ubuntu

For an entry in the applications menu, download the Debian package and run

```sh
sudo apt install ./verlet-desktop_0.1.0-alpha.2_amd64.deb
```

Open **Verlet** from the applications menu or run `verlet-desktop`.

<a id="try-the-next-alpha-build"></a>

## First launch

Choose **Start guide** to plot the motor’s requested and measured speed.
To try your own data, choose **Skip to Home** and drag a Verlet MCAP recording
onto the window. You can reopen the guide from **Help → Welcome to Verlet**.

Ready for hardware? [Connect a board](desktop.md#connect-a-board) and
[plot your first signal](desktop.md#find-a-live-signal).

<a id="test-the-cli-without-a-board"></a>

## Install the CLI

On **macOS and Windows**, the standalone app includes the matching CLI.
Open **Settings → Command line…**, choose **Install command** and open a new
terminal. See [CLI setup](desktop-cli.md) for PATH, replacement and removal.

### Prebuilt tools

Download a host ZIP for the CLI, daemon and desktop together. Extract the
entire ZIP and add its folder to PATH. The macOS `.app.zip` contains the
desktop bundle instead.

| Computer | Host ZIP |
| --- | --- |
| Apple silicon | [Download ZIP](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/verlet-0.1.0-alpha.2-aarch64-apple-darwin.zip) |
| Intel Mac | [Download ZIP](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/verlet-0.1.0-alpha.2-x86_64-apple-darwin.zip) |
| Windows x64 | [Download ZIP](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/verlet-0.1.0-alpha.2-x86_64-pc-windows-msvc.zip) |
| Linux x86-64 | [Download ZIP](https://github.com/hxyulin/verlet/releases/download/v0.1.0-alpha.2/verlet-0.1.0-alpha.2-x86_64-unknown-linux-gnu.zip) |

### Install with Cargo

With [cargo-binstall](https://github.com/cargo-bins/cargo-binstall), install the prebuilt CLI.
It includes the demo, web viewer and [patched probe-rs driver](probe-rs.md#driver-source).

```sh
cargo binstall verlet --version 0.1.0-alpha.2
```

To compile the CLI from [crates.io](https://crates.io/crates/verlet/0.1.0-alpha.2)
instead, use the command below. It enables the demo and uses upstream probe-rs.
For `verlet serve`, choose a prebuilt binary or [bundle the viewer](serve.md#packaging).

```sh
cargo install verlet --version 0.1.0-alpha.2 --locked --features mock
```

### Check the installation

Open a new terminal and print five simulated speed readings.

```sh
verlet doctor
verlet --mock watch motor.state --select speed --count 5
```

For [CLI and desktop updates](desktop-cli.md#check-for-updates), use the same
installation method you started with. To run the development version,
[build from source](guide.md#plot-the-demo-on-desktop).

## Original alpha ZIPs

The [first alpha](https://github.com/hxyulin/verlet/releases/tag/v0.1.0-alpha)
predates the guide, CLI installer and `doctor`. Use its original checksums
only for those archives.
