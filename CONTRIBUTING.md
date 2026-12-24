# Contributing to Verlet

Use a mock target or a short recording to reproduce a problem when possible.
Include the operating system, Verlet revision and exact command or desktop
steps. Remove private paths, probe serial numbers and sensitive samples
before sharing a log, screenshot or recording.

## Set up a checkout

Install [rustup](https://rustup.rs/) and your platform's native build tools.
The [toolchain file](rust-toolchain.toml) selects Rust, Clippy and rustfmt.
The host crates require Rust 1.99. The firmware SDK supports Rust 1.88.
Run commands from the repository root. By default `cargo run` starts the CLI.
Use `-p verlet-desktop` for the app, `-p verlet-daemon` for the service
or `--workspace` to check the eight workspace crates. Test the standalone
package with `cargo test --locked --manifest-path crates/verlet/Cargo.toml`.
Its separate workspace lets both packages build a binary named `verlet`.

Keep shared versions and lints in [Cargo.toml](Cargo.toml). Enable features
specific to one crate in its own manifest. See the [release guide](docs/release.md)
for registry and native packaging checks.

Install [prek](https://prek.j178.dev/installation/) and run `prek install` in
each worktree. This installs the pre-commit and commit-message hooks. Use
UTF-8 without a byte order mark, LF endings and a final newline. Review and
stage any fixes that a hook makes.

## Find the right crate

| Crate | Responsibility |
| --- | --- |
| [verlet](crates/verlet) | CLI installation and Rust API exports |
| [verlet-core](crates/verlet-core) | Typed capabilities, shared sessions, subscriptions, ELF discovery, probe access and the firmware link client |
| [verlet-cli](crates/verlet-cli) | The `verlet` executable, human output, JSON and JSON Lines |
| [verlet-firmware](crates/verlet-firmware) | `no_std` capability declarations, RAM mirrors and the read-only telemetry runtime |
| [verlet-embassy](crates/verlet-embassy) | Async USART adapter and opt-in executor profiling |
| [verlet-embassy-macros](crates/verlet-embassy-macros) | Optional task labels and timing hints for Embassy |
| [verlet-trace](crates/verlet-trace) | Execution events shared by firmware and host timeline analysis |
| [verlet-inspect](crates/verlet-inspect) | Shared desktop snapshots and queries, also for WebAssembly, and local IPC behind the `ipc` feature |
| [verlet-wire](crates/verlet-wire) | The recording and session Protobuf schemas with their conversions, also for WebAssembly |
| [verlet-can](crates/verlet-can) | Virtual CAN bus, passive frame capture and TOML signal descriptions |
| [verlet-chip](crates/verlet-chip) | Offline peripheral lookup and the generator for chip descriptions |
| [verlet-recording](crates/verlet-recording) | MCAP capture and offline replay |
| [verlet-client](crates/verlet-client) | The session client over any connection, with its message conversions, also for WebAssembly |
| [verlet-device](crates/verlet-device) | The session service on one task, for a browser that owns the serial port |
| [verlet-daemon](crates/verlet-daemon) | The `verletd` service and the local socket of its client |
| [verlet-ui](crates/verlet-ui) | Shared RXUI plots, chart layout and board, typed signal history, calculations, measurements and frequency analysis |
| [verlet-desktop](crates/verlet-desktop) | Native window, live sessions, tuning and saved workspaces |
| [verlet-web](crates/verlet-web) | Browser replay, WebGPU canvas and the live session client |

Keep board and robot conventions out of the core. Preserve exact values,
units, clock domains and gaps across clients. For changes to the probe-rs
pins, review [both attachment and cleanup](docs/probe-rs.md) together.

## Check a change

The [CI workflow](.github/workflows/ci.yml) runs the all-feature tests on
Linux, macOS and Windows. Linux also runs the file checks, default builds,
default tests and documentation checks. To reproduce the checks locally
in a POSIX shell, run

```sh
prek run --all-files
cargo test --workspace --all-features --locked
cargo check -p verlet-core --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --all-features --no-deps --locked
```

The [hooks](prek.toml) run `cargo fmt --all --check` and Clippy with all
features and warnings denied. Use `cargo fmt --all` to apply formatting.
Keep `Cargo.lock` in sync with intentional dependency changes.

For UI changes, run the offscreen interaction tests on a machine with a
graphics adapter and system fonts. The regular suite skips these tests.
Use the `native_` filter to include docking, drag and drop, narrow layouts
and the web viewer. Running one test at a time limits concurrent GPU use.

```sh
cargo test --locked -p verlet-desktop -p verlet-ui -p verlet-web --features mock -- --ignored native_ --test-threads=1
```

## Submit a change

- Use a [Conventional Commit](https://www.conventionalcommits.org/) subject,
  such as `fix(cli): preserve the last sample` or `feat(desktop): add a cursor`.
  Keep the entire message on one line. Omit bodies and trailers.
- Add a regression test for a bug. Use a deterministic mock for timing and
  failure paths. State which checks used hardware, a mock or replay.
- Update the [guide](docs/guide.md) for user-facing changes. Call out changes
  to the public API, CLI output, workspace format or MCAP schema. Include a
  screenshot for a visual change.

## License

Contributions are accepted under the same terms as Verlet, either the
[MIT License](LICENSE-MIT) or the [Apache License 2.0](LICENSE-APACHE).
