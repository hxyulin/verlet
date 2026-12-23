# Build firmware or bring your own ELF

Use **Open ELF…** in **Connect → SWD** or **Board tools** to select an
existing image. Build in your IDE or terminal as usual. If the file changes,
choose **Reload ELF** to read the new bytes and symbols. The CLI accepts
`--elf PATH` directly. Neither path needs project configuration, Cargo or
PolyFW. The build dialog accepts 32-bit little-endian Arm executables.

## Build from the desktop

1. Choose **Build… → Choose folder…** and select a trusted project folder.
   Discovery can run Cargo or PolyFW. Builds and scripts run with your
   account's permissions. Opening a workspace, recording or ELF never runs
   a build tool.
2. Choose a builder and target. Verlet detects `polyfw.toml`, `Cargo.toml`
   and `verlet-build.toml` in that order. **Command** works in any folder.
   Use **Refresh** after editing a manifest or preset.
3. Check **Build details** for the command, working directory and environment
   overrides. Choose **Build**. Watches continue while the build runs.
   **Cancel** stops the process group.
4. On failure, read the tool's diagnostics, use **Copy error**, fix the
   problem and retry. The old ELF stays selected. You can also choose
   **Open ELF…** from the error dialog.
5. On success, check the new filename and digest. In [Board tools](desktop.md#board-tools),
   choose **Review…** to check the chip, probe and sectors before confirming.

The desktop restores the last build form during this session. For up to
eight projects, it remembers the builder, target, Cargo options, PolyFW
profile and preset choices after a successful build. It stores these locally,
outside the project and workspace. Custom commands, free-text preset values,
environment overrides and output overrides stay out of that history.

Building changes only the pending image. Live sessions continue using the
symbols of the running firmware. After a confirmed flash, the desktop that
opened the probe tries to reconnect and resolve compatible watches. A joined
client needs to join the new session. Check missing inputs before tuning.

### Build tools on macOS

Finder can give apps a shorter `PATH` than your terminal. Verlet keeps the
inherited directories first. If macOS supplies only system paths, the
first build or target discovery reads `PATH` once from your noninteractive
login shell in your home directory. This runs your login startup files.
Verlet also checks Cargo's bin directories, `~/.local/bin` and Homebrew's
bin and Rustup directories. PolyFW needs both `plfw` and `cargo` for discovery.
For a custom toolchain, quit Verlet and run
`~/Applications/Verlet.app/Contents/MacOS/Verlet` from the configured shell.

## PolyFW

Install [PolyFW](https://github.com/inaku-Gyan/polyfw) with support for
`plfw info --json=2`. Verlet uses this versioned report to list firmware
IDs, chip names, profiles and exact ELF paths. The desktop can preselect
PolyFW's saved target. Builds always pass an explicit ID and profile.
Verlet leaves PolyFW's saved selection alone.

```sh
verlet build --project . --list
verlet build --firmware hku-tunnel-infantry-chassis --release --json
```

Use `--builder polyfw` to pick it explicitly. The CLI defaults to `dev`.
Use a profile listed by PolyFW. Verlet checks the path and chip again after
the build. A change during the build requires a refresh and another build.

## Commands and presets

For a single build, give the expected output path and pass the program and
its arguments after `--`. A relative output path starts in the selected
working directory. The path tells Verlet what to load. Configure the build
tool itself to write there.

```sh
verlet build --output out/board.elf -- make board
```

In the desktop, choose **Command**. Enter a command such as `make board`
and type the output path or browse to an existing ELF. The command field
uses shell-style quoting to split arguments, including on Windows. Put paths
with spaces or backslashes in single quotes. Verlet passes the arguments directly to the program.

For repeatable builds, add `verlet-build.toml` beside the project manifest.
Each preset can run a different program. For example, a project with
configured CMake build directories and a separate bench script can use

```toml
[presets.robot]
command = ["cmake", "--build", "build/{profile}", "--target", "{board}"]
elf = "build/{profile}/{board}.elf"
chip = "STM32H723VGTx"
speed_khz = 4000

[presets.robot.vars]
board = { default = "chassis", choices = ["chassis", "gimbal"] }
profile = { default = "Release", choices = ["Debug", "Release"] }

[presets.bench]
cwd = "firmware"
command = ["python3", "build.py", "--board", "{board}"]
elf = "out/{board}/firmware.elf"
vars.board = { default = "dm-mc02" }
vars.trace = { default = true }
env.TRACE = "{trace}"
```

```sh
verlet build --builder custom --list
verlet build --preset robot --set board=gimbal --set profile=Debug
verlet build --preset bench --set trace=false --output out/test.elf
```

`cwd` starts at the preset file's directory. Relative ELF paths start in
`cwd`. Substitution runs once in each argument, directory, environment
value, chip and ELF path. Use `{{` for a literal opening brace. Boolean
variables expand to `true` or `false`. Unknown variables and invalid choices
fail before execution. Keep secrets out of presets and arguments. Command
previews, logs and JSON can include them. For pipelines, call a trusted
script and pass variables as separate arguments.

The desktop fills an empty chip field and shows a warning for a different
chip. The suggested clock appears in the preview. The user controls the
actual SWD speed.

## Cargo

From the repository root, try the DM-MC02 CAN example. Install the
`thumbv7em-none-eabihf` target for the project's Rust toolchain first.
These commands require no probe. The shell example uses `jq`.

```sh
project=crates/verlet-embassy/examples/h723-usart
verlet build --project "$project" --list
verlet build --project "$project" --bin dm-mc02-can --features can \
  --release --locked --json > build.json
elf=$(jq -er .elf build.json)
digest=$(jq -er .sha256 build.json)
verlet board flash --chip STM32H723VG --elf "$elf" --sha256 "$digest" --dry-run
```

Use `-p PACKAGE` when several packages have the same binary name.
Without either selector, exactly one binary must exist among Cargo's
default members. `--profile NAME`, `--triple TARGET`, `--features a,b`,
`--no-default-features` and `--locked` select the build. Verlet reserves
`--target` for device names. With `--remote HOST`, the CLI runs on that
host and all paths refer to its filesystem.

## Build results

`--list --json` returns the project, available builders, selected builder
and its binaries, firmwares or presets. `build --json` returns `argv`, `cwd`,
`elf`, `sha256`, `diagnostics`, `output_state` and builder-specific fields.
Shell scripts should check the exit status before reading the result.
Failures produce an error on stderr and no new image. Desktop sharing and
MCP cannot invoke builds.

Cargo reports its executable directly (`cargo_reported`). For other builders
Verlet compares the previous and current ELF digests and reports `created`,
`changed` or `unchanged`. An unchanged ELF can mean a cache hit or a wrong
output path. Check the path before flashing.

Use the same `--sha256` for [flash and verify](board-control.md#review-a-flash-plan).
The hash covers the entire ELF, including debug information. A mismatch
stops the request before a board operation. The hash identifies the bytes
read from disk. It cannot establish whether a source file changed later.

## Troubleshooting

- **Wrong toolchain or linker.** Cargo runs in the selected directory.
  Local `.cargo/config.toml` and `rust-toolchain.toml` apply there.
  When started by Cargo, Verlet clears the outer package and toolchain
  selection. A desktop opened from Finder also searches the Cargo home
  and `~/.cargo/bin`. Start Verlet from your project shell if you need
  environment variables for a linker or a build script.
- **No executable or multiple executables.** Choose one binary and one
  target triple. Verlet reads Cargo's reported executable, including
  cached artifacts. It never searches an output directory for an old ELF.
- **Large builds.** Verlet keeps the final 64 KiB of each log stream. If the
  machine-readable output exceeds 32 MiB, the build returns an error.
  Build in a terminal and open the finished ELF directly.
