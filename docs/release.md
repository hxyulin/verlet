# Alpha releases

The first candidate is `0.1.0-alpha`. The host tools ship together in one ZIP
per platform. Only `verlet-firmware` targets crates.io. The desktop depends on
a Git revision of RXUI and the host tools use the pinned probe drivers.

## Rehearse locally

From the repository root, use the pinned Rust toolchain and Python 3.11 or newer.

```sh
cargo publish --dry-run --locked -p verlet-firmware
cargo build --release --locked -p verlet-cli -p verlet-daemon -p verlet-desktop --features mock --bins
python3 .github/scripts/package.py
```

Cargo verifies the SDK package without uploading it. The SDK includes both
linker scripts. Its repository integration tests use the matching host code
and stay outside the crate archive.

The packaging script writes the native ZIP to `target/dist`. It checks the
binstall URL and paths, extracts the ZIP, verifies all three versions and
reads a mock signal. The bundle includes the tracking demo and both licenses.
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

## Install after publication

Download the ZIP matching your Rust host triple from the
[release page](https://github.com/hxyulin/verlet/releases), verify the
archive against `SHA256SUMS` and extract it. Run `verlet-desktop tracking.verlet.toml`
from that directory to open the demo.

For a single tool, use a recent [cargo-binstall](https://github.com/cargo-bins/cargo-binstall)
with Git tag support. The tagged manifest tells binstall which executable
to extract from the shared ZIP.

```sh
cargo binstall --git https://github.com/hxyulin/verlet --tag v0.1.0-alpha --version 0.1.0-alpha --strategies crate-meta-data verlet-cli
```

Substitute `verlet-daemon` for `verletd` or `verlet-desktop` for the GUI.
Keep all host tools on the same release. After the SDK is published, a
firmware project can pin it with the following dependency.

```toml
[dependencies]
verlet-firmware = "=0.1.0-alpha"
```

See the [SDK guide](firmware-sdk.md) for linking and live signal discovery.
