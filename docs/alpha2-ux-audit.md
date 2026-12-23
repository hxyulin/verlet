# Desktop UX audit for 0.1.0-alpha.2

This audit covers the desktop at commit `1540846`. Fix the four failures under
[Before the tag](#before-the-tag) first. The remaining work mostly moves
existing controls and can follow in a later alpha.

Evidence labels:

- **Reproduced**: a throwaway UI test showed it this session.
- **Code**: read from the source, not run.

## Before the tag

### 1. A second recording can fail to start

**Reproduced.** Record always suggests
[`capture.mcap`](../crates/verlet-desktop/src/view.rs#L313). The writer
[never replaces a file](../crates/verlet-recording/src/capture.rs#L334).
If that name exists, the job stops at once. The only notice is
`File exists (os error 17)` in small status text. The run is not captured.

| Before | After |
| --- | --- |
| Record, accept the name, confirm any replace prompt, start the test, find out later that nothing was saved | Record, accept `sim-1-20261223-204700.mcap`, start the test |

Keep the no-overwrite rule. Suggest a unique name from the target and time.
If the name still exists, say "That file exists. Choose another name." and
reopen the save dialog.

**Accept when:** two recordings in a row with the suggested names both replay,
and choosing an existing file leaves its bytes unchanged and asks for a new name.

### 2. An unsaved probe tab cannot reconnect

**Reproduced** on a mock probe. After a disconnect, the tab has no
**Reconnect…** and **Disconnect** is disabled.
[The button requires a workspace file](../crates/verlet-desktop/src/view.rs#L832-L840),
although the tab still holds its probe, chip, mode, clock and ELF.
**Code:** a pulled probe, an external flash, a board restart and a failed
reconnect after flashing all end in the same state.

| Before | After |
| --- | --- |
| Close the tab, Connect, choose the probe, type the chip, open the ELF, select signals, rebuild the charts | Reconnect, check the probe and build, confirm |

Reuse the [reconnect after flash](../crates/verlet-desktop/src/hardware/tools/reconnect.rs#L23)
instead of adding a second path. That path already drops RAM edit access and
addresses from a different image. Keep both rules. Joined sessions need
**Rejoin**, because the desktop does not own them.

**Accept when:** an unsaved mock-probe tab reconnects with its watches and
charts, a missing probe leaves the tab intact with a retry, a changed ELF
never reuses manual addresses, and no RAM edit access carries over.

### 3. Opening an ELF first gives false errors

**Reproduced**, two causes:

- `app.axf`, `app.out` and `app-1.2` open as recordings and fail with
  `MCAP: Bad magic number`.
  [Routing uses the extension](../crates/verlet-desktop/src/workspace/actions.rs#L279-L285).
- A valid ELF shows "No probe found. Plug one in, then Refresh." No scan has run.
  Only [Connect](../crates/verlet-desktop/src/view.rs#L594-L608) scans.

| Before | After |
| --- | --- |
| Open ELF, read "Plug one in", check the cable, Refresh, choose the probe | Open ELF, choose **Find probes**, choose the probe |

Route by file content: ELF magic, then MCAP magic, then TOML. Track "not
scanned" separately from "none found". Keep the scan explicit, because the
documentation promises that opening a file never touches USB.

**Accept when:** the same ELF opens under all four names, an unknown file names
the supported types, and "No probe found" appears only after an empty scan.

### 4. Two different actions are called Apply

**Code.** For a running watch,
[**Apply**](../crates/verlet-desktop/src/view/browser.rs#L1038-L1052) changes
its rate or binding. In the parameter editor,
[**Apply**](../crates/verlet-desktop/src/view/parameters.rs#L168-L179) writes
to the target. Both render in one pane for a parameter that can also be
watched. The watch button also stays enabled with no change, when it
[does nothing](../crates/verlet-desktop/src/model.rs#L634-L642).

| Before | After |
| --- | --- |
| Apply (rate) and Apply (target write) | **Update watch**, shown only after a change, and **Write to target** |

Leave **Apply** on formula, analysis and step settings. They only change local views.

**Accept when:** no pane has two buttons with one label, an unchanged watch
offers no update, and only **Write to target** sends a parameter.

## Next alpha

| # | Problem | Change | Accept when |
| --- | --- | --- | --- |
| 5 | **Reproduced.** Cancelling Connect [forgets the form](../crates/verlet-desktop/src/view.rs#L606). The chip is typed again each time. | Restore the last chip, ELF path and clock. Never select a different probe on the user's behalf. Never restore Debug, RTT or RAM edit. | Reopening shows the last chip and ELF, and a different probe serial is left unselected. |
| 6 | **Reproduced.** The first SWD form asks for a [raw address](../crates/verlet-desktop/src/hardware.rs#L202) and shows about 20 controls. | Show Probe, Chip and Firmware (Open or Build). Move clock, mode, service, RTT and address entry into **Advanced**. Show non-default values on its closed row. | An SDK user connects without opening Advanced. A closed Advanced still shows "Debug" and its halt warning. |
| 7 | **Reproduced.** Closing a tab drops an unsent parameter draft without asking. The docs state that layouts are not saved on close. | Ask only when a draft or a changed saved workspace would be lost. | A clean tab closes in one click. A draft offers Cancel and Close. |
| 8 | **Reproduced.** A finished recording leaves only a path in the status bar, and a live tab has no [**Compare**](../crates/verlet-desktop/src/view.rs#L698-L703). | Add **Open recording** beside the saved message. The replay tab already offers Compare. | One click after Stop opens the exact file. |
| 9 | **Reproduced.** Workspace mixes appearance, layout, saving, sharing, CLI and updates. | See [Workspace split](#workspace-split). | Saving a layout never passes a sharing switch. |
| 10 | **Code.** Service off hides [Tasks](../crates/verlet-desktop/src/tasks.rs#L284). Service on refuses [RAM edits](../crates/verlet-desktop/src/hardware.rs#L311-L314). The form explains neither. | State both effects beside the option. | A user can choose correctly before connecting. |
| 11 | **Code.** After a local disconnect, watches read "Failed" even when the user asked for it. | Show "Stopped" after a requested disconnect. Keep "Failed" for a lost target. | The two cases look different. |

## Earlier suggestions, checked

| Suggestion | Verdict | Reason |
| --- | --- | --- |
| Confusing Apply buttons | **Fix now** | See item 4. Rename two buttons, not every Apply. |
| Read once and Edit are redundant | **Keep both, hide one** | Edit reads a baseline to guard the write. Read once also serves read-only signals. Hide Read once while the signal is being watched live. |
| Discard | **Keep** | It appears only with a draft, and Close replaces it otherwise. Escape already leaves the editor and keeps the draft. Losing a draft on tab close is the larger problem. |
| Board tools under Connect | **Consolidate** | Flash, reset and fault reads are not connection types. Keep one Board tools entry that uses the live session, or asks for a free probe when there is none. |
| Advanced SWD defaults | **Keep the defaults, hide the controls** | MEM-AP and Auto are the safer choices. The form should not ask everyone about them. |
| Duplicated Tasks entry | **Cut the toolbar toggle** | It appears only on service sessions. The Browser row also gives the state and the reason it is blocked. Low priority. |
| Empty States and Model | **Split the two** | Keep States and list watchable state signals when it is empty. Model is one built-in example arm, so show it only in demos or for workspaces that use it. |
| Overloaded Workspace | **Consolidate** | See item 9. |
| Private session discoverability | **Explain now, defer sharing** | Keep private sessions private by default. When the list is empty, explain that it shows shared sessions from `verlet attach` or `verlet serve`. Publishing a private session needs a daemon change and explicit consent. |

## The five tasks

| Task | Works today | Where it breaks |
| --- | --- | --- |
| Connect and plot | SDK catalog loads in one step. Errors stay in the form. | Items 3, 5, 6 |
| Tune | Baseline check, conflict handling, readback and Restore previous | Items 4, 7 |
| Record, replay, compare | Replay and two-run comparison, including moved files | Items 1, 8. A recording also keeps only the watches that were running at the start, and the UI does not say so. |
| Build or bring an ELF, flash, reconnect | Build choices are remembered. Review lists the sectors. A changed ELF is refused. Watches return after flashing. | Items 2, 3. Live Board tools opens on Read faults, so **Build…** stays hidden until the user picks Flash. |
| Work with an agent | Sharing is off by default. File, trigger and watch-removal requests need a click in the desktop. | One switch grants both viewing and live parameter writes. Requests return busy until the Workspace dialog closes. |

The agent track owns the design for that last row. This audit asks for two
outcomes: the switch must say that it allows writes, and sharing must not
block its first request.

## Simplification plan

1. **Cut:** the Tasks toolbar toggle, Model on ordinary sessions, and the
   no-op watch Apply.
2. **Consolidate:** Board tools into one entry, and all reconnects into one path.
3. **Move:** SWD options into Advanced, and app settings out of Workspace.
4. **Defer:** sharing a private session, docking Tasks, autosave and any new
   navigation system.
5. **Keep:** the flash review, no-overwrite recordings, explicit parameter
   writes, session-only RAM edits, MEM-AP by default and sharing off by default.

### Workspace split

| Place | Contents |
| --- | --- |
| Workspace | Save, Save as, Reload, Rebind, default view, Reset panels |
| Share | Local sharing, what it permits, Copy snapshot |
| Settings | Appearance, command line, updates |

## Release threshold

Tag alpha.2 when:

- items 1 to 4 pass their acceptance tests on the mock target;
- the full desktop test suite, including the GPU tests, passes;
- one physical board completes connect, plot, record twice, replay, flash,
  reconnect, unplug and reconnect;
- no known fault can lose a recording, select the wrong device or write
  without an explicit action.

Items 5 to 11 do not block this alpha. Finish 5 to 8 before beta.

## What was verified

Run on macOS from an exported copy of `1540846`:

- 230 regular desktop unit tests passed. So did the 50 GPU window tests
  selected by name.
- The build, review and flash test passed separately on the mock board.
- 11 throwaway probe tests covered the reproduced items above.
- Screenshots of the SWD form, ELF-first form, Workspace dialog,
  disconnected tab and recording error were inspected.

Not verified: physical hardware, USB scanning, real serial ports, native file
dialogs, Windows, Linux, packaged builds, and a live CLI or MCP client. The
replace prompt in item 1 comes from the operating system and was not exercised.
