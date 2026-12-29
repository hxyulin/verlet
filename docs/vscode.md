# VS Code extension

The [extension](../editors/vscode/extension.js) shows the desktop's workbench
in an editor tab. Its [guide](../editors/vscode/README.md) describes the
commands. It is not on the Marketplace yet.

Build the [web assets](web.md#build) with the `desk` feature of `verlet-web`.
Then package and install the extension:

```sh
sh .github/scripts/vscode.sh target darwin-arm64 target/release/verlet
code --install-extension editors/vscode/verlet-darwin-arm64-0.1.0.vsix
```

Name your own [platform](https://code.visualstudio.com/api/working-with-extensions/publishing-extension#platformspecific-extensions)
and program. Without both, the package holds no `verlet` program and uses the
one on `PATH`. Test the helper connection and the editor with:

```sh
VERLET=target/debug/verlet node --test editors/vscode/test/helper.test.js
sh editors/vscode/test/run.sh
```

The second command opens a separate VS Code window and needs WebGPU. Both
passed on Apple silicon with VS Code 1.151.1. Windows, Linux, Remote SSH and
vscode.dev are untested.

## How it works

| Part | Task |
| --- | --- |
| [`page/webview.js`](../editors/vscode/page/webview.js) | Mounts the WASM workbench and asks the extension for files and connections |
| [`extension.js`](../editors/vscode/extension.js) | Opens and saves files, keeps the settings and passes session messages on. Uses no Node API. |
| [`helper.js`](../editors/vscode/helper.js) | Runs [`verlet host --stdio`](daemon.md#editor-helper), one process for a window, and one `verlet host --build` for each firmware build |

The page may read files in the folder of an opened document and files that the
user chose to save. It replaces a file only if nothing else changed it. The
workbench tab keeps its layout with the workspace. Replay tabs share theirs.

The extension connects only in a trusted workspace. The helper passes session
messages on without filtering them, so a view can do what the daemon allows a
local client. The daemon checks every write against the value that the view
last read.

Firmware builds and **Share** also need a trusted workspace. The daemon writes
every recording, so a recording goes on while its view is closed. A view that
resumes the session shows it again.

## One workbench, two hosts

The rest of this page is the design behind the extension and what it still
lacks.

Open **Verlet** in an editor group beside source code. Keep the RXUI dock
layout inside that editor. Register a [read-only custom editor](https://code.visualstudio.com/api/extension-guides/custom-editors)
for MCAP files so users can choose **Open With** without taking over recordings
from other tools. A replay can be interactive without editing the MCAP.

1. **Rust UI.** Compile the desktop's whole `Desk` view to WASM and mount it in
   VS Code and on the website. Keep [verlet-ui](../crates/verlet-ui/src/lib.rs)
   for shared widgets. The desktop and WASM hosts supply file, session and window
   operations. Keep plot drawing,
   cursor motion, formulas and measurements local to the view.
2. **VS Code extension.** Package the JS, fonts and WASM with the extension.
   Load them with [webview resource URIs](https://code.visualstudio.com/api/extension-guides/webview)
   and restrict resource roots to those assets and the recording's folder. Set
   the roots before the HTML. The extension handles commands, file URIs, theme
   changes, dialogs, source navigation and process lifetime.
   The extension reads files for the page. Pass files and live data as [ArrayBuffers](https://code.visualstudio.com/api/references/vscode-api#Webview).
3. **Native helper.** [`verlet host --stdio`](daemon.md#editor-helper) runs on
   the machine with the probe and joins every view of a window to the daemon.
   The session client, handles and write permits live in the view's WASM. The
   helper keeps the attachments and their tokens, so a session outlives its
   view. It passes session messages on without filtering them, so a view can do
   what the daemon allows a local client. Start it only in a trusted workspace,
   and load no remote content in the webview. The [browser
   gateway](serve.md#browser-gateway) stays read-only.

Use a version handshake. Bind each request to the open view and session
generation. Send bounded batches with acknowledgments and report missed
samples. Keep command replies independent of plot backpressure. When an
editor hides or reloads, stop forwarding frames. Restore a snapshot and
recent history on return. A recording must survive losing the canvas.
Make ownership explicit when the last editor closes. Never retry a write,
flash or reset after losing its reply.

## Desktop parity

| Workflow | Reuse | Work still needed |
| --- | --- | --- |
| Replay, plots, docking, cursors, spectrum and task timeline | [Browser replay](web.md#what-the-desktop-and-browser-share) and shared Rust widgets | Restore per-editor state, handle split views and theme changes. RXUI has no other web renderer, so the fallback replays one signal. |
| Formulas, triggers, states, trial comparison and workspaces | Shared analysis and expression code, desktop editors | Separate desktop panels from native file dialogs and workers. Translate VS Code URIs at the host boundary. `Desk` already shows the recorded write journal. |
| Live watches, symbols, SDK catalog and STM32 peripherals | Daemon subscriptions and native ELF/DWARF discovery | Feed the full workbench from typed batches. The existing live web client plots one signal. Keep a matching ELF for lazy symbol selection. A joined session alone lacks the owner's ELF. |
| Tuning, parameter sets and restore | Checked writes, baselines, readback and journal | Keep baseline handles in Rust. Invalidate them across session changes. Show conflicts without resending edits. |
| Arbitrary RAM edits | The service's private `RamEdit` attachment | Only the view that connected the board can add one, after the user turns on **Allow editing** in the Table or chooses **Enable RAM edit**. The daemon refuses it for a shared session. Never open a second probe owner. |
| RTT, serial, CAN observers and task traces | Native console cursors, observer reads and trace reader | Broker a shared stream across split views. The task trace has one reader. Avoid draining RTT twice. |
| Record, recover and compare | Daemon jobs and native MCAP reader | Recovery and CAN capture work on simulated data. Keep large files native and send the visible range. The browser currently reads the entire file on the page thread. Native playback also has [decoded limits](recording.md#limits-and-failure-handling). |
| Flash, verify, reset, halt, inspect and backtrace | [Board client](../crates/verlet-client/src/client/board.rs) and the desktop dialogs | Works on a simulated board. A backtrace line opens its source. Not tried on a physical board. |
| Firmware builds | Native build providers | Works in a trusted workspace. Not tried over SSH. |
| Agent access | CLI and MCP session tools | Works. The view answers the desktop inspection protocol through the helper after **Share** is on. |
| Settings, menus and shortcuts | Shared preferences and actions | Use VS Code settings, keybindings and commands. VS Code owns window chrome and extension updates. Keep the native helper version compatible. |
| Accessibility | Keyboard navigation in RXUI | The current canvas exposes one accessible label. Add a semantic DOM bridge or native VS Code controls for the accessible tree. GPU drawing alone cannot provide it. The RXUI 0.2.0 web host also lacks clipboard and IME input. |

## Where the probe lives

Prefer a [workspace extension host](https://code.visualstudio.com/api/advanced-topics/extension-host)
for local projects and Remote SSH workspaces with the probe on the workspace
machine. Label the machine in the connection picker. A local probe with a
remote build needs a local helper and explicit artifact transfer. Confirm
the digest at the probe end. A remote process cannot open local USB by
following a workspace path. Use [extension messages](https://code.visualstudio.com/api/advanced-topics/remote-extensions)
instead of assuming localhost means the same machine on both sides.

A [browser-only extension](https://code.visualstudio.com/api/extension-guides/web-extensions)
on vscode.dev cannot spawn the native helper. Offer replay there. Webviews
cannot open serial, HID or USB devices on any host. The web extension host may
reach them through an experimental VS Code command, which is untested. Other
live operations need a separately reachable backend. A running external debug
adapter can own the probe on any host. Require a handoff or a shared owner
before claiming simultaneous stepping and watches.

## First checks

1. Open the same MCAP on desktop and in VS Code. Compare exact cursor values,
   gaps and analysis. Test a split editor, hide and restore, reload, theme
   change, keyboard focus, WebGPU failure and an untrusted workspace.
2. Join a mock session in both clients. Record from VS Code while the editor
   is hidden. Make one checked edit from the CLI and reject a stale edit in
   the editor. Replay the file and compare the write journal.
3. Build a firmware project, review flash, reconnect and jump from a
   backtrace to source. Repeat with the workspace and board on the same SSH
   host. Test a busy probe and an interrupted connection before supporting
   split-host flash.
