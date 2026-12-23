# Alpha releases

The `0.1.0-alpha` host tools ship together in one ZIP per platform.
Crates.io source builds use upstream probe-rs 0.32.0. GitHub archives and
Git checkout builds use the [patched driver](probe-rs.md#driver-source)
to reduce USB round trips on CMSIS-DAP probes.

## Rehearse locally

From the repository root, use the pinned Rust toolchain and Python 3.11 or newer.
[Build the web assets](web.md#build) before packaging the CLI.

```sh
cargo publish --dry-run --locked --workspace
VERLET_WEB_DIST="$PWD/target/web-dist" cargo build --release --locked -p verlet-cli -p verlet-daemon -p verlet-desktop --features mock --bins
python3 .github/scripts/package.py
```

Cargo verifies the workspace packages without uploading them. The SDK includes both
linker scripts. Its repository integration tests use the matching host code
and stay outside the crate archive.

The packaging script writes the native ZIP to `target/dist`. It checks the
binstall URL and paths, extracts the ZIP, verifies all three versions and
reads a mock signal. It starts the extracted CLI on an isolated endpoint and
checks its embedded live page, replay page, JavaScript and Wasm. The bundle includes the tracking demo and both licenses.
It contains command-line executables, including the native desktop executable.
The alpha has no signed installer or notarized macOS app bundle.

## Run the workflow

Use **Actions → Alpha release**. The default **dry-run** mode builds and
tests packages, uploads workflow artifacts and verifies the checksums.
It requires no publication credentials. The matrix covers Linux x86-64,
Windows x86-64 and both Apple silicon and Intel macOS.

For a release, check that normal CI passes on the commit and review the
dry-run artifacts. Protect the `github-release` and `crates-io` environments
with required reviewers and tag restrictions. Select the matching existing
tag, such as `v0.1.0-alpha`, when dispatching either publication mode.

- **github** creates a GitHub prerelease with the four archives and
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
