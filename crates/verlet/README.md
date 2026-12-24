# Verlet

Watch embedded signals, record MCAP files, replay traces and inspect a running
[Verlet desktop](https://github.com/hxyulin/verlet/releases) from scripts or MCP.

## Install the CLI

Choose the prebuilt binary for optimized CMSIS-DAP reads and the mock target.

```sh
cargo binstall verlet --version 0.1.0-alpha.2
verlet --mock watch motor.state --select speed --count 5
```

To build from crates.io sources with upstream probe-rs 0.32.0, run
`cargo install verlet --version 0.1.0-alpha.2 --locked --features mock`.
The `verlet-cli` package installs the same executable. Install either one.

The crates.io build omits the [probe-rs patch](https://github.com/hxyulin/verlet/blob/main/docs/probe-rs.md#driver-source)
included in GitHub binaries and Git checkout builds. On CMSIS-DAP, the patch
combines address setup and data reads, batches scattered addresses and keeps
independent requests in flight to reduce USB round trips.

## Use the Rust API

```toml
[dependencies]
verlet = { version = "=0.1.0-alpha.2", default-features = false }
```

Use [verlet::core](https://docs.rs/verlet/0.1.0-alpha.2/verlet/core/) for the complete
host API. Enable `elf` for discovery and `probe-rs` for live memory access.
For embedded targets, use the [no_std firmware SDK](https://crates.io/crates/verlet-firmware)
directly.
