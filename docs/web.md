# Browser replay

Use **Open web app** on the [homepage](https://hxyulin.github.io/verlet/)
or go straight to the [viewer](https://hxyulin.github.io/verlet/app/).

For a live signal, use [`verlet serve`](serve.md) on the machine with the
probe. This guide covers offline replay.

Open a Verlet MCAP locally, select a signal and use the time slider to inspect
its last observation at or before the cursor. Press **Play** to advance in
recorder time. Switch speed during playback or pause and use the arrow keys
on the slider to move one microsecond at a time.

The page reads the chosen file in memory. It opens no probe or daemon
connection and sends no recording data to a server. The only requests load
the viewer assets and, when you choose **Try example**, a bundled recording.
The [PI demo](https://hxyulin.github.io/verlet/app/#example) opens at the
11.53 rad/s peak marked on the homepage. The chart shows the full recording.
Choose a field to inspect its values or press **Play** to continue from the peak.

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

Build the WebAssembly module and assemble the site. Node.js 22.12 or
newer can run the optional check against the generated bindings.

```sh
cargo build --locked --release --target wasm32-unknown-unknown -p verlet-web
PATH="$PWD/target/web-tools/bin:$PATH" sh .github/scripts/pages.sh
node .github/scripts/check-pages.mjs
python3 -m http.server --bind 127.0.0.1 --directory target/pages 8000
```

The script creates `target/pages` for static hosting and `target/web-dist`
for the [local CLI gateway](serve.md#packaging).

Visit [localhost](http://127.0.0.1:8000/). Choose **Replay example** or
open a [file recorded by Verlet](recording.md). RXUI draws the chart using
WebGPU. Browsers without WebGPU draw the same trace with Canvas 2D.

## GitHub Pages

The [Pages workflow](../.github/workflows/pages.yml) builds the site on
pull requests and publishes from `main` using GitHub Actions. It checks
the project-relative links and decodes the bundled MCAP with the actual
WebAssembly module before deployment.

The [homepage](../site/index.html) aligns trials 1 and 3 from the bundled
recording at the start of each step. Move the pointer, drag a finger or
focus the plot and use the arrow keys to compare the nearest sample from
each trial. The time axis uses recorder time since each trial began.

A small inline script reads the points from the SVG. The traces and initial
peak remain visible with JavaScript disabled. Only `app/` loads the Wasm
viewer. The static site has no daemon connection. It accepts no recording
URLs or pairing tokens.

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
