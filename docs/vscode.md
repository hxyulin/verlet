# VS Code extension design

The goal is to run the same debugging and tuning workflows inside desktop
VS Code, with no separate Verlet window. The replay extension below exists.
The rest of this page is a proposal.

## Replay extension

The [extension](../editors/vscode/extension.js) opens an MCAP file in an editor
tab with the [browser viewer](web.md). Right-click the file and choose
**Open in Verlet**. It is not on the Marketplace yet. Build the
[web assets](web.md#build), then package and install it:

```sh
sh .github/scripts/vscode.sh
code --install-extension editors/vscode/verlet-0.1.0.vsix
sh editors/vscode/test/run.sh
```

The last command opens recordings in a separate VS Code window and prints
whether WebGPU started. Without WebGPU, the editor replays one signal and shows
the reason. The test passed on Apple silicon with VS Code 1.151.1. Windows,
Linux and Remote SSH are untested.

## One workbench, two hosts

Open **Verlet** in an editor group beside source code. Keep the RXUI dock
layout inside that editor. Register a [read-only custom editor](https://code.visualstudio.com/api/extension-guides/custom-editors)
for MCAP files so users can choose **Open With** without taking over recordings
from other tools. A replay can be interactive without editing the MCAP.

1. **Rust UI.** Compile the desktop's whole `Desk` view to WASM and mount it in
   VS Code and on the website. Keep [verlet-ui](../crates/verlet-ui/src/lib.rs)
   for shared widgets. The desktop and WASM hosts supply file, session and window
   operations. The replay extension uses the
   [web viewer](../crates/verlet-web/src/app.rs) until then. Keep plot drawing,
   cursor motion, formulas and measurements local to the view.
2. **VS Code extension.** Package the JS, fonts and WASM with the extension.
   Load them with [webview resource URIs](https://code.visualstudio.com/api/extension-guides/webview)
   and restrict resource roots to those assets and the recording's folder. Set
   the roots before the HTML. The extension handles commands, file URIs, theme
   changes, dialogs, source navigation and process lifetime.
   The page fetches a recording through its resource URI. Pass batched live
   data as [ArrayBuffers](https://code.visualstudio.com/api/references/vscode-api#Webview).
3. **Native helper.** [`verlet host --stdio`](daemon.md#editor-helper) runs on
   the machine with the probe and joins every view of a window to the daemon.
   The session client, handles and write permits live in the view's WASM. The
   helper keeps the attachments and their tokens, so a session outlives its
   view. It passes session messages on without filtering them, so a view can do
   what the daemon allows a local client. Start it only in a trusted workspace,
   and load no remote content in the webview. The [browser
   gateway](serve.md#browser-gateway) stays read-only. The extension does not
   start the helper yet.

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
| Arbitrary RAM edits | Desktop direct attachment | Current service sessions expose declared parameters and read-only memory additions. Extend the service with explicit per-session RAM edit authorization or use an exclusive native direct attachment. Never open a second probe owner. |
| RTT, serial, CAN observers and task traces | Native console cursors, observer reads and trace reader | Broker a shared stream across split views. The task trace has one reader. Avoid draining RTT twice. |
| Record, recover and compare | Daemon jobs and native MCAP reader | Keep large files native and send the visible range. The browser currently reads the entire file on the page thread. Native playback also has [decoded limits](recording.md#limits-and-failure-handling). |
| Build, flash, verify, reset, halt and backtrace | Native build providers and [board client](../crates/verlet-daemon/src/client/board.rs) | Honor [Workspace Trust](https://code.visualstudio.com/api/extension-guides/workspace-trust), keep review tied to exact bytes and probe, invalidate stale handles on reconnect. Map frames to source locations. |
| Agent access | CLI and MCP session tools | Session access alone cannot see a cursor, draft or chart selection. Expose the existing desktop inspection contract from the new host with the same sharing switch. |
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
