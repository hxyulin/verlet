# Alpha releases

The `0.1.0-alpha` host tools ship together in one ZIP per platform.
Crates.io source builds use upstream probe-rs 0.32.0. GitHub archives and
Git checkout builds use the [patched driver](probe-rs.md#driver-source)
to reduce USB round trips on CMSIS-DAP probes.

## Desktop downloads

The next release adds standalone downloads alongside the existing host ZIPs.
Each desktop build includes the demo and can start its own daemon.
The macOS and Windows apps can [install the matching CLI](desktop-cli.md).
Check the download against `SHA256SUMS` before opening it.

| Platform | Download | Open Verlet |
| --- | --- | --- |
| Linux x86-64 | `.AppImage` | Mark the file executable and launch it. Without FUSE, pass `--appimage-extract-and-run`. |
| Debian or Ubuntu amd64 | `.deb` | Run `sudo apt install ./verlet-desktop_<version>_amd64.deb` and open Verlet from the application menu. |
| Windows x86-64 | `.exe` | Run the portable executable directly. |
| macOS | `.app.zip` | Choose `aarch64` for Apple silicon or `x86_64` for Intel. Unzip and drag Verlet.app into Applications. |

Linux binaries use the Ubuntu 24.04 build environment. Both formats need
compatible system libraries, a graphical session and a GPU driver.
The Windows executable is unsigned. The macOS bundle has an ad hoc signature
and no notarization. Windows and macOS may block downloaded builds.

To build the packages, follow the [local rehearsal](#rehearse-locally).
On Ubuntu install `desktop-file-utils`, `dpkg-dev` and `squashfs-tools`.
The Linux script downloads the [AppImage runtime](https://github.com/AppImage/type2-runtime/releases/tag/20251108)
and checks its pinned SHA-256 digest before use.

Find the downloads in `target/dist`. If the [site icon](assets/verlet.svg)
changes, run `uv run .github/scripts/icons.py` and commit the regenerated
assets in `crates/verlet-desktop/icons`.

## Rehearse locally

From the repository root, use the pinned Rust toolchain and Python 3.11 or newer.
[Build the web assets](web.md#build) before packaging the CLI.

```sh
cargo publish --dry-run --locked --workspace
VERLET_WEB_DIST="$PWD/target/web-dist" cargo build --release --locked -p verlet-cli -p verlet-daemon -p verlet-desktop --features mock --bins
python3 .github/scripts/package.py
# On Windows (Git Bash), embed the CLI after creating the host ZIP.
if [ "$OSTYPE" = msys ]; then
  VERLET_BUNDLED_CLI="$(pwd -W)/target/release/verlet.exe" cargo build --release --locked -p verlet-desktop --features mock --bin verlet-desktop
fi
python3 .github/scripts/desktop.py
```

Cargo verifies the workspace packages without uploading them. The SDK includes both
linker scripts. Its repository integration tests use the matching host code
and stay outside the crate archive.

The packaging script writes the native ZIP to `target/dist`. It checks the
binstall URL and paths, extracts the ZIP, verifies all three versions and
reads a mock signal. It starts the extracted CLI on an isolated endpoint and
checks its embedded live page, replay page, JavaScript and Wasm. The bundle includes the tracking demo and both licenses.
The desktop script checks the version inside each download. It also validates
the Linux launcher, verifies both macOS signatures and watches a demo signal
through a temporary link to the bundled helper. On Windows it compares the
SHA-256 digest of the decompressed CLI with the release executable.

## Run the workflow

Use **Actions → Alpha release**. The default **dry-run** mode builds and
tests packages, uploads workflow artifacts and verifies the checksums.
It requires no publication credentials. The matrix covers Linux x86-64,
Windows x86-64 and both Apple silicon and Intel macOS.

For a release, check that normal CI passes on the commit and review the
dry-run artifacts. Protect the `github-release` and `crates-io` environments
with required reviewers and tag restrictions. Select the matching existing
tag, such as `v0.1.0-alpha`, when dispatching either publication mode.

- **github** creates a GitHub prerelease with four host ZIPs, five desktop downloads and
  `SHA256SUMS`. It requires a fresh release tag and uses the workflow token.
- **crates-io** publishes only the firmware SDK. Set `CARGO_REGISTRY_TOKEN`
  in the `crates-io` environment with permission to publish that crate.
  Check the exact version before approval. Each version can be published once.

Each mode rebuilds from the selected ref. Publication requires the tag to
match the workspace alpha version. Use a new version and tag for corrections.

## Publish the complete crate set

Publish the matching RXUI dependencies first. Review each version and dry run.
The workspace requires exact prerelease versions. Keep the standalone
`crates/verlet` manifest in sync. Cargo can publish the workspace in dependency
order. If publishing individually, publish `verlet-chip` before `verlet-cli`,
`verlet-can` and `verlet-trace` before `verlet-core` and `verlet-recording`, and both `verlet-trace` and
`verlet-embassy-macros` before `verlet-embassy`. Publish `verlet-ui` before
`verlet-desktop` and `verlet-web`.
Wait for the workspace packages to appear in the index before publishing `verlet`.

Before shipping a new chip description, review the
[source and redistribution terms](../crates/verlet-chip/README.md#where-the-data-comes-from).
The CLI embeds the description in each binary.

```sh
cargo publish --locked --workspace
cargo publish --locked --dry-run --manifest-path crates/verlet/Cargo.toml
cargo publish --locked --manifest-path crates/verlet/Cargo.toml
```

If an upload stops partway through, check the index before retrying. Select
only missing packages with `-p`. The SDK-only workflow is unnecessary when
publishing the whole workspace.

## Install after publication

Download the ZIP matching your Rust host triple from the
[release page](https://github.com/hxyulin/verlet/releases), verify the
archive against `SHA256SUMS` and extract it. Run `verlet-desktop tracking.verlet.toml`
from that directory to open the demo.

Install one copy of the CLI. Both `verlet` and `verlet-cli` install `verlet`.
Use the explicit prerelease version with either installer.

```sh
# Prebuilt
cargo binstall verlet --version 0.1.0-alpha
# From crates.io sources, without the CMSIS-DAP patch
cargo install verlet --version 0.1.0-alpha --locked --features mock
```

Substitute `verlet-daemon` for `verletd` or `verlet-desktop` for the GUI.
Keep all host tools on the same release. Pin the firmware SDK separately.

```toml
[dependencies]
verlet-firmware = "=0.1.0-alpha"
```

See the [SDK guide](firmware-sdk.md) for linking and live signal discovery.
