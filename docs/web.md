# Browser replay

Use **Open web app** on the [homepage](https://hxyulin.github.io/verlet/)
or go straight to the [viewer](https://hxyulin.github.io/verlet/app/).

For a live signal, use [`verlet serve`](serve.md) on the machine with the
probe. This guide covers offline replay.

The viewer fills the window and draws on one WebGPU canvas. One
[RXUI](https://github.com/hxyulin/rxui) view holds the start screen, the
header, the docked panes, the transport and the status line. The HTML around
the canvas supplies the file chooser and loads the WebAssembly module.

Choose **Open MCAP** or drop a file on the window. The start screen also
opens three examples:

| Example | Contents | Direct link |
| --- | --- | --- |
| **PI gain step** | Signals | [`#example`](https://hxyulin.github.io/verlet/app/#example) |
| **Task trace** | Tasks | [`#tasks`](https://hxyulin.github.io/verlet/app/#tasks) |
| **Tasks and signals** | Both | [`#mixed`](https://hxyulin.github.io/verlet/app/#mixed) |

The viewer reads the chosen file in memory. It opens no probe or daemon
connection and sends no recording data to a server. The only requests load
the viewer assets and, for **PI gain step**, a bundled recording. That
example opens at the 11.53 rad/s peak marked on the homepage. The other two
examples ship inside the WebAssembly module.

Each recording opens in its own tab in the header, up to eight. Click a
tab to switch and use the cross on the active tab to close it. A file that
does not decode leaves the open recordings in place and reports the reason
in the header. The status line at the bottom counts the streams, events
and task records of the active tab.

## Layout

The window follows the [desktop replay view](desktop.md):

| Pane | Contents |
| --- | --- |
| **Browser** | The signal tree with its search field, and the inspector of the selected signal |
| **Analysis** | The charts |
| **Watches** | Values at the playhead or measurement cursor for signals added to charts |
| **Tasks** | The [task timeline](task-timeline.md#shared-view) |

A recording gets only the panes it has data for. Drag a divider to resize
a pane. Drag a tab onto another pane to stack or split them. The button
beside the Verlet name hides and shows the browser. A window narrower than
720 px or shorter than 520 px stacks all panes as tabs of one group.

The layout lasts until the tab closes. The browser saves no workspace.

## Play

**Play** advances in recorder time at 0.01× to 2×. Drag the slider to
seek. Playback continues from the new position. **Previous** and **Next**
step the playhead to the neighboring recorded event. The bar shows the
playhead and the duration in seconds.

Every control takes the keyboard focus with Tab. The slider moves with the
arrow keys, Page Up, Page Down, Home and End. With no control focused,
Space plays or pauses, the left and right arrows move the playhead by 1%
of the recording, and Home and End jump to its ends.

## Browse signals

The browser lists each stream with its fields below it. Type in **Search
signals** to filter by name. Select a signal to see its type, unit, rate,
target and clock in the inspector, with its value at the playhead.
**Plot** adds the signal to the charts and **Hide** removes it from view.
**Measure** starts a measurement on it.

The watch table includes each signal added to a chart, even when hidden.
Click a watch name to reveal the signal in **Browser**. Verlet opens its
group and clears the search if it hides the signal. Click the swatch to
show or hide the trace. During a measurement the table reads at the active
cursor and adds the change between A and B and the mean.

## Compare signals

The charts work like the [desktop charts](charts.md). The first two
signals open plotted. Signals with one unit share a chart.

- **+ Chart** and **+ Trace** search the recording and place a signal. A
  signal joins the axis that already has its unit. A different or unknown
  unit takes the right axis. A chart whose two axes are in use rejects a
  third unit.
- Drag a recorded signal onto a plot to preview its axis and add it.
  Drag a legend name to another plot to move it. Hold Alt (Option on
  macOS) or Control to copy it.
- Drag a chart title above, below or beside another chart. A pair stacks
  when space is tight. Drag a divider to resize or double-click it to
  equalize. Double-click the title to maximize or restore.
- Click a legend name to measure, analyze, solo, move, copy or remove a
  trace. Click the pencil to change its name and color. Click the swatch
  in the legend to hide it.
- The chart menu renames, maximizes, duplicates, reorders, resizes and
  removes a chart.
- The arrow in the toolbar undoes the last chart edit, up to 64 steps.

Scroll over a chart to zoom. Move the pointer to compare nearby samples.
Choose **Measure** or Shift-drag to place A and B. Playback pauses. Drag
either cursor to adjust the interval. With the chart focused, the left and
right arrow keys step between samples and Escape ends the measurement.
The strip above the charts shows the interval and the statistics of the
measured trace. **More…** lists every trace on that clock, pins a metric
beside a legend entry, names a marker at a cursor and adds a reference
line.

**Frequency…** in the strip analyzes the measured interval. **Frequency &
spectrum…** in a trace menu analyzes the visible window. Both open the
[oscillation analysis](charts.md#find-oscillations): cycle timing from
level crossings, and the spectrum with its peaks.

Playback uses recorder time to place each chart window. The chart measures
intervals on the signal's original clock. Two devices can report different
times for samples that the recorder received together.

The browser replay has no formulas, triggers, compared runs or state
pages. Use the [desktop app](desktop.md) for those.

## Inspect tasks

A recording with a [task trace](recording.md#task-traces) adds the
**Tasks** pane. A file with only a trace shows the timeline alone.

The white line follows the playhead: the newest task event that the
recorder had written by that position. Scroll to zoom, drag to pan and
Shift-drag to measure. Click a task for its statistics.

The timeline is the same RXUI widget as in the desktop. The browser has no
live task trace.

## Without WebGPU

When the canvas cannot start, the page falls back to plain HTML. It opens
a file or a bundled example, lists the fields in a **Signal** menu and draws
the chosen field over the whole recording on a 2D canvas. **Play** and the
slider move a cursor, and the readout shows the last observation at or
before it. A task-only file shows its summary. Comparison, measurement
and the task timeline need WebGPU.

## Build

Run from the repository root. The desktop and browser crates share one
[RXUI version](../Cargo.toml). The WebAssembly build needs a Clang with
the wasm32 target and an archiver that understands WebAssembly objects.
On macOS, set `AR_wasm32_unknown_unknown` to the path of `llvm-ar` before
building. The system archiver can leave Zstandard symbols unresolved.

Install the target and the CLI matching the wasm-bindgen crate in
[Cargo.lock](../Cargo.lock).

```sh
rustup target add wasm32-unknown-unknown
cargo install wasm-bindgen-cli --version 0.2.129 --locked --root target/web-tools
```

The Pages build also renders the Markdown guides with mdBook. The chapter
order lives in [the sidebar](../site/SUMMARY.md). To build the manual alone,
run the first two commands below. Node.js 22.12 or
newer can run the optional check against the generated bindings.

```sh
cargo install mdbook --version "=0.5.4" --locked
python3 .github/scripts/docs.py
cargo build --locked --release --target wasm32-unknown-unknown -p verlet-web
PATH="$PWD/target/web-tools/bin:$PATH" sh .github/scripts/pages.sh
node .github/scripts/check-pages.mjs
python3 -m http.server --bind 127.0.0.1 --directory target/pages 8000
```

The script creates `target/pages` for static hosting and `target/web-dist`
for the [local CLI gateway](serve.md#packaging).

Visit [localhost](http://127.0.0.1:8000/). Choose an example or
open a [file recorded by Verlet](recording.md).

The [VS Code extension](vscode.md#replay-extension) packages the same
viewer.

The viewer's layout and input run without a browser. These tests render
the whole view offscreen and drive it with pointer and key events. They
need a graphics adapter and system fonts.

```sh
cargo test --locked -p verlet-web -p verlet-ui -- --ignored native_controls
```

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
drawing, sample history, the chart layout and its axis rule, trace colors,
measurements, the frequency analysis, the task timeline and the theme.
The desktop owns saved workspaces, formula editing, triggers and local
daemon connections, and draws its own chart board over the shared layout.
The browser opens files as bytes. The replay page mounts the shared
[chart board](../crates/verlet-ui/src/board.rs) and timeline inside
[one view](../crates/verlet-web/src/workspace.rs) and follows the system's
light or dark scheme. The live page of `verlet serve` mounts the single
chart viewer for its one signal.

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
- The canvas exposes no accessibility tree. A screen reader announces one
  label for the whole viewer.
- The viewer ignores the recorded write journal.

## Changing values from a browser

A web page can watch and record a board. It does not change values. For
tuning, use the desktop, the [VS Code extension](vscode.md) or the CLI.
This was decided on 25 December 2026 for two reasons.

- **Serial.** The firmware runtime has no write request yet. Its
  [checked writes](firmware-runtime.md#checked-writes-stage-2) are a design.
- **SWD.** probe-rs has never read a chip from a browser in this project. The
  [benchmarked probe](swd-performance.md) uses CMSIS-DAP v1 over HID, which
  would need a new WebHID driver. No round trip was measured.

Add checked writes to the firmware runtime first. The desktop and CLI gain
from them too, and every browser with Web Serial can then use them. Consider
browser SWD only after 1,000 timed `DAP_Info` round trips over WebHID show a
useful rate.

Whichever comes first must read a value back after each write and never
repeat a write whose reply was lost.
