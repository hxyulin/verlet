# Browser replay

Use **Open web app** on the [homepage](https://hxyulin.github.io/verlet/)
or go straight to the [viewer](https://hxyulin.github.io/verlet/app/).

For a live signal, use [`verlet serve`](serve.md) on the machine with the
probe. This guide covers offline replay.

Open a Verlet MCAP and press **Play** to advance in recorder time. The
**Signal** menu chooses the field for the readout. The slider shows its last
observation at or before the playhead. Pause and use the arrow keys on the
slider to move one microsecond at a time.

The page reads the chosen file in memory. It opens no probe or daemon
connection and sends no recording data to a server. The only requests load
the viewer assets and, when you choose **Try example**, a bundled recording.
The [PI demo](https://hxyulin.github.io/verlet/app/#example) opens at the
11.53 rad/s peak marked on the homepage.

## Compare signals with WebGPU

The RXUI chart starts with the first two signals. Click a signal to show or
hide it. Choose a field from **Signal** to add one outside the first 256.
Up to eight can be visible at once. Hide one to make room for another.
The viewer groups signals by clock and unit.

Scroll over the chart to zoom. Move the pointer to compare nearby samples.
Choose **Measure** or Shift-drag to place A and B. Drag either cursor to
adjust the interval. With the chart focused, the left and right arrow keys
step between samples and Escape clears the measurement. A and B snap to the
first visible signal on that clock.

Playback uses recorder time to place each chart window. The chart measures
intervals on the signal's original clock. Two devices can report different
times for samples that the recorder received together.

## Inspect tasks

A recording with a [task trace](recording.md#task-traces) adds the
[task timeline](task-timeline.md#shared-view) below the chart. A file with
only a trace shows the timeline alone. The footer lists the number of
tasks and trace records, the target and the lost events.

The white line follows the playhead: the newest task event that the
recorder had written by that position. Scroll to zoom, drag to pan and
Shift-drag to measure. Click a task for its statistics.

The timeline is the same RXUI widget as in the desktop and needs WebGPU.
Without it, the page says so and still replays the signals. The browser
has no live task trace.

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
WebGPU. The Canvas 2D fallback draws one field over the full recording.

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

## What the desktop and browser share

Both hosts compile [verlet-ui](../crates/verlet-ui/src/lib.rs) for plot
drawing, sample history, measurements and the task timeline. The desktop owns docking, saved
workspaces, formula editing and local daemon connections. The browser
opens files as bytes. Its WebGPU canvas uses the shared chart for replay
and for the single live signal selected in `verlet serve`.

For a remote bench today, open the [gateway link](serve.md#external-access).
The gateway serves its own client and checks the WebSocket origin. A future
connection from Pages to a different host would need explicit pairing with
that session. The bench would still own the probe.

## Scope

- Gaps, absent elements and nonfinite values interrupt the trace. The
  readout preserves the recorded value, including 64-bit counters.
- The browser accepts files up to 128 MiB. The shared reader also enforces
  its decoded recording limits. Replay visits up to 4,096 schema nodes
  across all streams. Decoding runs on the page thread and large files
  can pause interaction. For longer sessions use the [desktop app](desktop.md).
- The viewer ignores the recorded write journal.
