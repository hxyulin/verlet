# Desktop startup and settings

The desktop prototype opens Home, keeps live sessions running behind it and
stores preferences and recent paths together in one versioned, atomically
replaced `desktop.json`. The file lives under `~/Library/Application Support/Verlet`
on macOS, `%LOCALAPPDATA%/Verlet` on Windows and `$XDG_CONFIG_HOME/verlet`
on Linux (default `~/.config/verlet`).

The sections below describe the intended behavior. The prototype offers
English only. Notify and Off work. Auto download stays disabled until the
verification step is ready. Model visibility still depends on the build
feature. Edit commands target text fields. The native menu bar is available
on macOS and Windows. Linux keeps the in-app controls.

## Home

Show Home in the empty window on launch and after the last tab closes.
Keep the app bar and Settings gear. Hide the dock, session controls and
empty plotting area until a tab opens. A file argument, file drop or
`--session` follows the existing open path directly. If it fails, show the
reason and a recovery action on Home.

Use one left-aligned column with **Open file…** and **Connect…** at the top.
Connect includes joining a running session. Put **Try demo** beside them
when the build includes it. Opening Home from the File menu or the + menu
keeps live tabs, watches and recordings running. Switching tabs leaves Home.

Below the actions, show **Recent** as a compact list. A saved workspace
already represents a project. Reuse it without introducing a project format.

- Remember the last ten successfully opened or saved workspaces, recordings
  and experiments. Show the name, file kind and parent folder. Disambiguate
  duplicate names with enough of the path to tell them apart.
- Keep one entry per path. Move it to the top on success. Never scan disks,
  probe hardware or wait for a network volume to draw Home.
- Offer **Locate…** and **Remove** if an open fails because a file moved.
  Removing an entry leaves the file alone. Hide the section when empty.
- Reopen through the same file handler. A saved probe workspace still goes
  through Connect. Never run builds, attach probes, restore sharing, flash
  firmware or apply gains on launch.

## First use

On the first visit to Home, use the space above Recent for **Get started**.
Offer a language choice when translations exist, a short path for each main
action and **Skip**. Keep all actions available immediately.

- **Try demo** opens the existing motor demo. Suggest dragging a signal from
  Browser to a chart, then changing a gain in the tuning demo.
- **Open file…** accepts a saved workspace or MCAP recording for offline use.
- **Connect…** opens connection setup. An ELF can supply SDK signals and
  symbols. The user can connect without choosing a variable.

Dismiss the guide after Skip or the first successful action. Cancellation
and failed opens keep it available. **Help → Get started** brings it back.
Launching directly into a file or session never interrupts the user.

## Settings

Expand the existing gear into one scrollable settings view. Open it from
Home, any tab or Cmd+, on macOS and Ctrl+, elsewhere. Close with Escape
or the close button and restore focus. Apply preferences immediately. Keep
device choices and chart layouts in the workspace.

| Group | Control | Default and behavior |
| --- | --- | --- |
| General | Language | System, falling back to English. Offer only complete translations. Hide the picker while English is the only choice. |
| General | Appearance | System. Keep Light, Dark and High contrast. Follow OS changes only in System mode. |
| General | Remember recent files | On. Turning this off clears stored paths. Offer Clear recent files separately. |
| Updates | Automatic updates | Notify. Also offer Auto download and Off. Show last check, current version and Check now. |
| Tools | Command line | Reuse install, status and removal where the bundled CLI supports them. |
| Advanced | Manual RTT addresses | Off. When enabled, show manual entry only in expanded options if the ELF has no RTT symbol. |
| Advanced | Experimental views | Off. Show individual switches for features present in the build, starting with the model viewer. |

Keep preferences and recent files out of shared workspaces. Write atomically, default absent fields and preserve an
unreadable file until the user chooses to reset it. Report save failures
inline. Do not persist permission to write RAM or enable desktop sharing.

Use stable message keys for translated commands, menus, dialogs, accessibility
labels and errors. Keep user labels, symbols, units and machine output intact.
Test long translations and missing keys before exposing a second language.

### Updates

Use the existing GitHub release selection rules. Prerelease builds may
suggest newer prereleases. Stable builds only suggest stable versions.
Show the default policy and its Settings link on first use. Defer scheduled
checks until after first use. Opening a file directly can bypass onboarding,
so expose the same setting on every tab.

- **Notify** checks in the background at most once a day and places a quiet
  indicator on the gear. Show the version and release link in Settings.
- **Auto download** also stages the matching desktop package in the user's
  cache. Show progress, Cancel and Reveal in folder. The user installs it
  and decides when to restart. Never interrupt a recording or a probe job.
- **Off** cancels pending work and makes no automatic requests. **Check now**
  remains available and only fetches release information.

Match OS, CPU and package format. For a download, verify the signature of
`SHA256SUMS` with the embedded [release public key](../release-key.pem), then verify the exact asset
against its entry before exposing the file. Discard partial or invalid files.
Keep the release link available when the asset is missing or the install is
managed externally. Bound downloads and timeouts. Surface failures in
Settings without repeated startup dialogs. Ship Notify and Off first if the
verified download path is still under test.

## Native menus and dialogs

Use RXUI's [native menu commands](https://github.com/hxyulin/rxui/blob/f078d07f5180e8e01db9a8498987eb8aa7035e7c/crates/rxui/src/native_menus.rs)
on macOS and Windows. RXUI wraps [muda](https://docs.rs/muda/latest/muda/)
and resolves each handler, enabled state and shortcut against the focused
window. Its winit host cannot attach GTK menus on Linux. Keep the in-app
commands there and avoid initializing the native menu bar on that platform.

| Menu | Commands |
| --- | --- |
| Verlet on macOS | About, Settings…, Check for updates…, Quit |
| File | Home, Open file…, Connect…, Save workspace…, Close tab |
| Edit | Undo, Redo, Cut, Copy, Paste, Select all, Settings… outside macOS |
| View | Browser, Watches, Tuning, Console, Reset layout |
| Help | Get started, Documentation, About and Check for updates… outside macOS |

Reuse typed commands across shortcuts, menus and existing buttons. Resolve
Undo against the focused text editor before the chart history. Disable
session commands on Home. Keep board actions in the active session where
the target and consequences are visible.

Keep RXUI's existing [rfd](https://docs.rs/rfd/latest/rfd/) file dialogs
for Open, Save and Locate. Use native alerts for simple discard decisions.
Keep Connect, build output, firmware review, tuning and Settings inside RXUI
where users need live status, validation and multiple controls.

## Delivery and checks

1. Add preference storage and Home. Check first launch, direct opens, missing
   files, duplicate names, the last tab closing and returning to a live tab.
2. Add the skippable guide and persistent Settings. Check keyboard focus,
   narrow windows, OS theme changes and unreadable preferences.
3. Route the native menus through existing commands. Check shortcut delivery
   once per action, disabled states and cancellation on each OS.
4. Exercise the updater with a fake clock and local release fixtures. Check
   Off without network access, stale releases, wrong architectures, invalid
   signatures, interrupted downloads and a running recording.
