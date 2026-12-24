# Alpha releases

The next local candidate is `0.1.0-alpha.2`. The published `0.1.0-alpha`
remains available. The host tools ship together in one ZIP per platform.
Crates.io source builds use upstream probe-rs 0.32.0. GitHub archives and
Git checkout builds use the [patched driver](probe-rs.md#driver-source)
to reduce USB round trips on CMSIS-DAP probes.

The desktop, web viewer and shared UI need RXUI 0.2.0. Until it lands on
crates.io, the Git pin supports local builds and GitHub rehearsals. Before
tagging alpha.2, replace the workspace pin with `rxui = "=0.2.0"`, update
the lockfile and rerun the native and WebAssembly checks. The firmware SDK
and CLI have no RXUI dependency.

## Desktop downloads

The next release adds standalone downloads alongside the existing host ZIPs.
Each desktop build includes the demo and can start its own daemon.
The macOS and Windows apps can [install the matching CLI](desktop-cli.md).
[Verify the download](#verify-a-download) before opening it.

| Platform | Download | Open Verlet |
| --- | --- | --- |
| Linux x86-64 | `.AppImage` | Mark the file executable and launch it. Without FUSE, pass `--appimage-extract-and-run`. |
| Debian or Ubuntu amd64 | `.deb` | Run `sudo apt install ./verlet-desktop_<version>_amd64.deb` and open Verlet from the application menu. |
| Windows x86-64 | `.exe` | Run the portable executable directly. |
| macOS | `.dmg` or `.app.zip` | Choose `aarch64` for Apple silicon or `x86_64` for Intel. Open the disk image, drag Verlet.app onto Applications and eject the image. The ZIP contains the same app. |

Linux binaries use the Ubuntu 24.04 build environment. Both formats need
compatible system libraries, a graphical session and a GPU driver.
The Windows executable has no Authenticode signature. The macOS bundle has an ad hoc signature
and no notarization. Windows and macOS may block downloaded builds.

To build the packages, follow the [local rehearsal](#rehearse-locally).
On Ubuntu install `desktop-file-utils`, `dpkg-dev` and `squashfs-tools`.
The Linux script downloads the [AppImage runtime](https://github.com/AppImage/type2-runtime/releases/tag/20251108)
and checks its pinned SHA-256 digest before use.

Find the downloads in `target/dist`. If the [site icon](assets/verlet.svg)
changes, run `uv run .github/scripts/icons.py` and commit the regenerated
assets in `crates/verlet-desktop/icons`.

## Package manager files

The release workflow prepares files for two other repositories. It does
not submit a WinGet PR or push to a tap.

| Workflow mode | Actions artifact | Use |
| --- | --- | --- |
| `dry-run` | `distribution-preview` | Inspect the names, aliases and checksums from this build. The test key is disposable. |
| `github` | `distribution-release` | Use these files after the immutable release is available. |

Each artifact contains a directory named for the tag. A new build can
change the hashes even at the same commit. Never submit preview hashes.

To regenerate the files independently, use a trusted checkout of the tag.
Download the release's `SHA256SUMS` and `SHA256SUMS.sig` into `target/dist`.
Run the [generator](../.github/scripts/distribution.py) from the repository
root with Python 3.10+ and OpenSSL 3 or newer.

```sh
python3 .github/scripts/distribution.py v0.1.0-alpha.2
```

The generator verifies the checksum signature with [the repository
key](../release-key.pem) and writes `target/distribution/release/v0.1.0-alpha.2/`.
Keep the tag, key and manifests together when reviewing an update.

### WinGet

Copy the contents of `winget-pkgs/` into a checkout of
[Microsoft's community repository](https://github.com/microsoft/winget-pkgs).
The preview package uses the x64 host ZIP. The release check tests that
the archive contains the CLI, daemon and desktop at the paths used by
the [WinGet aliases](https://raw.githubusercontent.com/microsoft/winget-cli/master/schemas/JSON/manifests/v1.28.0/manifest.installer.1.28.0.json).

On a clean Windows test account, validate the directory and test the
published download. Local manifest installation requires WinGet's
`LocalManifestFiles` setting.

```powershell
$manifest = 'manifests/h/hxyulin/Verlet/Preview/0.1.0-alpha.2'
winget validate --manifest $manifest
winget install --manifest $manifest
```

Open a new terminal and check `verlet --version`, `verletd --version`
and `verlet-desktop`. Test removal with
`winget uninstall --id hxyulin.Verlet.Preview --exact`. For subsequent
releases, also test upgrading from the previous preview. Then
[submit the manifest directory for review](https://learn.microsoft.com/en-us/windows/package-manager/package/repository).

### Private Homebrew tap

Copy `homebrew-tap/Formula/` and `homebrew-tap/Casks/` into the root of
the private [tap repository](https://docs.brew.sh/How-to-Create-and-Maintain-a-Tap).
The formula installs `verlet` and `verletd` from the Apple silicon,
Intel Mac or Linux x86-64 ZIP. The cask installs only `Verlet.app` from
the matching DMG. The tap controls access to the recipes. The binaries
remain public GitHub release assets.

After the tap exists and you have read access, use its authenticated
[Git URL](https://docs.brew.sh/Taps). For example, with an SSH key and a
tap named `hxyulin/homebrew-tap`, run

```sh
brew tap hxyulin/tap git@github.com:hxyulin/homebrew-tap.git
brew install hxyulin/tap/verlet
brew test hxyulin/tap/verlet
# macOS only
brew install --cask hxyulin/tap/verlet-desktop
```

Check `type -a verlet` if Cargo or the app previously installed a command.
Use Homebrew for updates to these installs. Before recommending the cask,
[sign and notarize](https://developer.apple.com/help/account/certificates/create-developer-id-certificates)
the macOS distribution and test Gatekeeper on a clean Mac. Review
[Homebrew's cask criteria](https://docs.brew.sh/Acceptable-Casks) before
submitting to the public catalog.

## Before beta

Keep the next build on the 0.1.0 alpha line while checking these workflows.

- Exercise the [board control checklist](board-control.md#hardware-testing-backlog)
  on a physical board. Use a single binary and a multi-board project. Check
  review cancellation, digest mismatch, flash, verify, reset and reconnect.
  Restore matching watches and make changed types and missing inputs visible.
- Record while a desktop, CLI and MCP share a session. Apply a parameter,
  refuse a stale edit, stop recording and compare the replay. Check a
  disconnect during capture and confirm a failed file is reported.
- Run the [one-hour desktop check](#one-hour-desktop-check) with the extracted ZIP.
- Open a saved workspace and MCAP from alpha.2. Check docks, long signal
  names, keyboard tuning, charts and trial comparisons at 960 × 660.
- Download and verify the alpha archives on each supported platform.
  Start the packaged desktop from the OS launcher, build a trusted project,
  test the CLI install action where available and check update discovery.
- Resolve any bug that can select the wrong device, flash unreviewed bytes
  or lose a recording. Extend the workflow's version check before a beta.

Damiao adapter transmission remains experimental. A USB transfer alone
does not establish delivery on CAN. Keep physical reverse transmission
and the separate UART bench check in the hardware backlog.

## Rehearse locally

From the repository root, use the pinned Rust toolchain and Python 3.11 or newer.
[Build the web assets](web.md#build) before packaging the CLI.

While the workspace pins RXUI to Git, rehearse the other 13 packages with
`cargo publish --dry-run --locked --workspace --exclude verlet-desktop --exclude verlet-ui --exclude verlet-web`.
After switching to crates.io, run the full rehearsal below.

```sh
cargo publish --dry-run --locked --workspace
VERLET_WEB_DIST="$PWD/target/web-dist" cargo build --release --locked -p verlet-cli -p verlet-daemon -p verlet-desktop --features mock --bins
python3 .github/scripts/package.py
# On Windows (Git Bash), embed the CLI after creating the host ZIP.
if [ "$OSTYPE" = msys ]; then
  export VERLET_BUNDLED_CLI="$(pwd -W)/target/release/verlet.exe"
fi
VERLET_DESKTOP_PACKAGE=standalone cargo build --release --locked -p verlet-desktop --features mock --bin verlet-desktop
python3 .github/scripts/desktop.py
```

Cargo verifies the workspace packages without uploading them. The SDK includes both
linker scripts. Its repository integration tests use the matching host code
and stay outside the crate archive.

The packaging script writes the native ZIP to `target/dist`. It checks the
binstall URL and paths, extracts the ZIP, verifies all three versions and
reads a mock signal. It runs `doctor`, records a short stream and replays
both that stream and the bundled example. It starts the extracted CLI on an isolated endpoint and
checks its embedded live page, replay page, JavaScript and Wasm. The bundle includes a quick start, the tracking workspace, a PI gain
recording, the matching agent skill and both licenses.
The desktop script checks the version inside each download. It also validates
the Linux launcher, verifies both macOS signatures and watches a demo signal
through a temporary link to the bundled helper. It verifies the DMG, mounts
it read-only and checks the Applications shortcut and both executables. On Windows it compares the
SHA-256 digest of the decompressed CLI with the release executable.

## One-hour desktop check

Use a new folder for the extracted host ZIP. Open a terminal there.
These commands start a mock on a separate daemon endpoint.

```sh
export VERLET_DAEMON_ENDPOINT="soak-$$"
session=$(./verlet --mock attach)
./verlet record sim.speed --session "$session" --rate 100 -o hour.mcap --json
./verlet-desktop --session "$session"
```

Keep the job ID from the record command. Plot `sim.speed` at 100 Hz. Leave
the window visible at a fixed size. Track resident memory and CPU time for
the desktop and daemon at 5, 15, 30 and 60 minutes. Compare CPU seconds per
minute across intervals. A steady rise in that rate or in resident memory
after warm-up needs investigation. The desktop keeps at most ten seconds
and 10,000 events per raw history. At 100 Hz the recording should stay
below the [recording limits](recording.md#limits-and-failure-handling).

Move a panel, then quit the desktop with the live tab selected. Run
`./verlet-desktop` without arguments in the same terminal. Check that the
same session, plot and layout return. Quit again. Use the job ID below.

```sh
./verlet recordings --session "$session" --stop JOB_ID --json
./verlet detach "$session"
./verlet replay hour.mcap --instant --count 4
./verlet-desktop
```

Check the final sample and missing counts. With the session gone, the
desktop should open Home and offer the last layout without reconnecting.

## Run the workflow

Use **Actions → Alpha release**. The default **dry-run** mode builds and
tests packages, uploads workflow artifacts and verifies the checksums.
It rehearses signing with a disposable key and discards the test signature.
It requires no publication credentials. The matrix covers Linux x86-64,
Windows x86-64 and both Apple silicon and Intel macOS.

The [asset list](../.github/scripts/release-assets.sh) drives both the
rehearsal and publication. Each job checks the complete manifest before
signing. Put release notes in [`.github/releases/<tag>.md`](../.github/releases/v0.1.0-alpha.2.md)
before tagging. Without that file, GitHub generates the notes.

For a release, check that normal CI passes on the commit and review the
dry-run artifacts. Select the matching existing tag when dispatching
either publication mode.

- **github** creates an immutable prerelease with four host ZIPs, seven desktop
  downloads, `SHA256SUMS` and its detached Ed25519 signature, `SHA256SUMS.sig`.
  GitHub locks the tag and assets when the draft is published.
- **crates-io** publishes `verlet-firmware-macros` and `verlet-firmware` in
  dependency order. Set `CARGO_REGISTRY_TOKEN` in the `crates-io`
  environment with permission to publish both crates.
  Check the exact version before approval. Each version can be published once.

Each mode rebuilds from the selected ref. Publication requires the tag to
match the workspace alpha version. Use a new version and tag for corrections.

## Release signing

The `github-release` environment accepts only `v*` tags and requires
`@hxyulin` to approve each deployment. Administrators cannot bypass review.
Before approving, check the tagged commit, workflow, signing script and
public key. A workflow running from the tag can read the environment secret
after approval.

Only the signing step receives `VERLET_RELEASE_SIGNING_KEY`, an Ed25519
private key in PEM format. It signs the exact bytes of `SHA256SUMS`.
The job verifies the signature against the [public key](../release-key.pem)
before it creates the release. The secret never goes into the desktop app,
build jobs or release assets. The workflow checks that the public key
in `crates/verlet-desktop/release-key.pem` matches the repository key.
Update both copies together when rotating the key.

GitHub does not provide a way to read the stored key back. If the secret is
lost or compromised, suspend signing, generate a new key pair and replace
the environment secret and public key together. Publish the new fingerprint
through a trusted channel. Keep the old public key for older releases.

## Verify a download

The original `v0.1.0-alpha` predates signing and immutability. It has checksums
only. For subsequent signed releases, put the download, `SHA256SUMS` and
`SHA256SUMS.sig` in one directory. Use `release-key.pem` from a checkout
you trust. Keep a copy separate from the files you download.

The first signing key's SHA-256 fingerprint (DER public key) is
`5312cedde9b7d8d8ae96af0b326f75c8cd5a2a816ec072b96f5fcddce032743b`.
Check it with `openssl pkey -pubin -in release-key.pem -outform DER | openssl dgst -sha256`.

With OpenSSL 3 or later, verify the manifest before checking a file against it.
Replace the key path with the path to your trusted copy.

```sh
openssl pkeyutl -verify -rawin -pubin -inkey /path/to/release-key.pem \
  -in SHA256SUMS -sigfile SHA256SUMS.sig
```

Continue only if OpenSSL reports `Signature Verified Successfully`. On Linux
or macOS, run `shasum -a 256 --check --ignore-missing SHA256SUMS` and require
an `OK` line for the exact file you downloaded. On Windows, compare the
result of `Get-FileHash -Algorithm SHA256 .\<filename>` with its entry.
[Auto download](desktop-cli.md#check-for-updates) performs both checks
before it offers the file. Verify files downloaded in a browser yourself.

## Publish the complete crate set

Publish the matching RXUI dependencies first. Review each version and dry run.
The workspace requires exact prerelease versions. Keep the standalone
`crates/verlet` manifest in sync. Cargo can publish the workspace in dependency
order. If publishing individually, publish `verlet-firmware-macros` before
`verlet-firmware`, `verlet-chip` before `verlet-cli`,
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
[release page](https://github.com/hxyulin/verlet/releases),
[verify the archive](#verify-a-download) and extract it. Run `verlet-desktop tracking.verlet.toml`
from that directory to open the demo.

After the GitHub release and crates.io uploads are live, update the download
links in [Install Verlet](install.md) and the [README](../README.md).
Link each desktop package from the release assets, remove the preview notice
and keep the host ZIPs under CLI setup. Check both paths on the published site.
Install one copy of the CLI. Both `verlet` and `verlet-cli` install `verlet`.
Use the explicit prerelease version with either installer.

```sh
# Prebuilt
cargo binstall verlet --version 0.1.0-alpha.2
# From crates.io sources, without the CMSIS-DAP patch
cargo install verlet --version 0.1.0-alpha.2 --locked --features mock
```

Substitute `verlet-daemon` for `verletd` or `verlet-desktop` for the GUI.
Keep all host tools on the same release. Pin the firmware SDK separately.

```toml
[dependencies]
verlet-firmware = "=0.1.0-alpha.2"
```

See the [SDK guide](firmware-sdk.md) for linking and live signal discovery.
