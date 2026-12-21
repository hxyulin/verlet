# Browser replay

Open a Verlet MCAP locally, select a signal and use the time slider to inspect
its last observation at or before the cursor. Press **Play** to advance in
recorder time. Switch speed during playback or pause and use the arrow keys
on the slider to move one microsecond at a time.

The page reads the chosen file in memory. It opens no probe or daemon
connection and sends no recording data to a server. The only requests load
the viewer assets and, when you choose **Try example**, a bundled recording.
The example lasts 55 ms and starts at 0.01× speed.

## Build

Run from the repository root. The desktop and browser crates share one
[RXUI revision](../Cargo.toml). The WebAssembly build needs a Clang with
the wasm32 target and an archiver that understands WebAssembly objects.
On macOS, set `AR_wasm32_unknown_unknown` to the path of `llvm-ar` before
building. The system archiver can leave Zstandard symbols unresolved.

Install the target and the CLI matching the wasm-bindgen crate in
[Cargo.lock](../Cargo.lock).

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root target/web-tools
```

Build the WebAssembly module, generate the JavaScript bindings and copy the
page and example into the same directory.

```sh
cargo build --locked --release --target wasm32-unknown-unknown -p verlet-web
target/web-tools/bin/wasm-bindgen --target web --out-dir target/verlet-web \
    target/wasm32-unknown-unknown/release/verlet_web.wasm
cp crates/verlet-web/index.html crates/verlet-web/viewer.js target/verlet-web/
cp crates/verlet-recording/tests/fixtures/v1-39359e3.mcap target/verlet-web/example.mcap
python3 -m http.server --bind 127.0.0.1 --directory target/verlet-web 8000
```

Visit [localhost](http://127.0.0.1:8000/). Choose **Try example** or open a
[file recorded by Verlet](recording.md). RXUI draws the chart on a WebGPU
canvas. If the canvas cannot start, the HTML controls, time cursor, exact
readout and extrema remain available.

## Scope

- View one field at a time. Names include the stream number, member or array
  index, type and unit when present. Array indices come from the declared bound.
- The cursor and chart use host receipt time across all streams. The chart
  shows the entire file. Gaps, absent elements and nonfinite values interrupt
  the trace. The readout preserves the recorded value, including 64-bit counters.
- The browser accepts files up to 128 MiB. The shared reader also enforces
  its decoded recording limits. Schema expansion stops at 4,096 fields or
  16,384 visited nodes. Decoding runs on the page thread and large files
  can pause interaction. For longer sessions use the [desktop app](desktop.md).
- The viewer ignores the recorded write journal. Use the desktop app for
  overlays, calculations and workspaces.
