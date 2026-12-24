# Desktop startup and settings

The desktop opens Home, keeps live sessions running behind it and
stores preferences and recent paths together in one versioned, atomically
replaced `desktop.json`. The file lives under `~/Library/Application Support/Verlet`
on macOS, `%LOCALAPPDATA%/Verlet` on Windows and `$XDG_CONFIG_HOME/verlet`
on Linux (default `~/.config/verlet`).

The development build offers English, Notify and Off. The sections below
include plans for translation and automatic installation. Model visibility still depends on the build
feature. Edit commands target text fields. The native menu bar is available
on macOS and Windows. Linux keeps the in-app controls.

## Home

On an ordinary launch, first try to [resume the last joined session](desktop.md).
An explicit file or session takes priority. When that session has ended,
offer the layout on Home without opening a new probe.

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

## First use proposal

The desktop currently explains the Home buttons under **Get started**.
Replace those tips with **Welcome to Verlet** on the first empty launch.
Use the existing window. Keep **Skip to Home** visible and let Escape do
the same thing. A launch file, an explicit session or a resumed session
takes priority. Keep any error and recovery controls visible if opening fails.

Offer one hands-on example and two direct paths into the app.

- **Start guide** opens a simulated motor. Show a small speed response next
  to the button. Omit this choice in builds without the mock feature.
- **Connect a board** opens the existing Connect view. Let the user join a
  session or select a probe without first choosing a variable.
- **Open a file** opens the system picker. Support the same files and drops
  as Home, including firmware, recordings and workspaces.

Put the current update policy, **Command line…** and **Settings…** in the
footer. Closing these tools or cancelling the picker returns to Welcome.
Installing the CLI is optional. Keep appearance and update choices in Settings.

### Guided motor demo

Use a private simulation with one speed chart. Demonstrate each action with
a virtual pointer, then let the user perform it. Keep **Show me** and
**End guide** available. With reduced motion, show static markers instead.

1. Drag `command` onto the speed chart or use **+ Trace** to add it.
   Space on a new signal would create a separate chart.
2. Choose **Freeze** when a complete run is available. Mark the measured
   peak and compare it with the requested speed.
3. Choose **Live** to resume. Offer **Explore the demo** to open a regular
   simulation with all controls available.

Keep the guide separate from real sessions, saved layouts and the resume
choice. Real recordings continue in the background. Closing the guide
returns to the previous workspace if it was opened from Help during a
session. On first launch it goes to Home.

Reuse the existing completion preference. Skip or a successful open marks
Welcome as seen. Preserve that choice across upgrades. **Help → Welcome to
Verlet** can reopen it without changing the preference or the update schedule.
Keep an entry on Home for platforms without a native Help menu.

## Settings

Expand the existing gear into one scrollable settings view. Open it from
Home, any tab or Cmd+, on macOS and Ctrl+, elsewhere. Close with Escape
or the close button and restore focus. Apply preferences immediately. Keep
device choices and chart layouts in the workspace.

| Group | Control | Default and behavior |
| --- | --- | --- |
| General | Language | System, falling back to English. Offer only complete translations. Hide the picker while English is the only choice. |
| General | Appearance | System. Keep Light, Dark and High contrast. Follow OS changes only in System mode. |
| General | Remember files and layouts | On. Turning this off clears stored paths and layout copies. Offer Clear recent files separately. |
| Updates | Update checks | Notify. Off disables scheduled checks. Standalone builds offer Auto download. |
| Tools | Command line | Reuse install, status and removal where the bundled CLI supports them. |
| Advanced | Manual RTT addresses | Off. When enabled, show manual entry only in expanded options if the ELF has no RTT symbol. |
| Advanced | Experimental views | Off. Show individual switches for features present in the build, starting with the model viewer. |

Keep preferences and recent files out of shared workspaces. Write atomically, default absent fields and preserve an
unreadable file until the user chooses to reset it. Report save failures
inline. Do not persist permission to write RAM or enable desktop sharing.

Use stable message keys for translated commands, menus, dialogs, accessibility
labels and errors. Keep user labels, symbols, units and machine output intact.
Test long translations and missing keys before exposing a second language.

## Automatic installation proposal

The development build supports [verified downloads](desktop-cli.md#check-for-updates).
Installation remains manual. The following design covers the next step.

Keep **Notify** as the default when upgrading. Preserve the existing Off
choice. Offer **Auto download** only for formats with verified staging.
After enabling it, the user can choose **Install on quit** for a specific
version or keep working and use **Restart and install** later. A scheduled
check or download must never restart Verlet. Keep the release page accessible
even if the automatic path fails.

### 1. Download and verify

Use the existing GitHub release and prerelease rules. Derive the filename
from a build-time package identifier, the host and the newer semantic
version. Never infer ownership from the executable name alone. Treat
unknown formats as manual installs. Require a complete uploaded asset,
`SHA256SUMS` and `SHA256SUMS.sig`. The original alpha has no signature.

- Build release URLs from the fixed repository and canonical tag. Limit
  redirects to GitHub's HTTPS asset hosts. Bound time, bytes and disk use.
  Use a private per-user staging directory and an exclusive update lock.
- Verify the exact manifest bytes with the [release public key](../release-key.pem)
  embedded in the running build. Require exactly one entry for the expected
  filename. Stream the asset to a temporary file and compare its SHA-256
  digest before making it available. Recheck before installation.
- Show progress and Cancel in Settings. Cancel or Off clears partial files
  and any queued install. Leave the current installation intact on failure.
  Offer Retry or View release with the reason. Keep staged updates out of
  shared workspaces, CLI automation and MCP.

### 2. Replace only a supported installation

| Format | Proposed behavior |
| --- | --- |
| macOS app | Pilot on a writable app bundle. Evaluate [Sparkle](https://sparkle-project.org/documentation/) for replacement and relaunch. It needs an update feed, ordered build numbers and signed archives. Our signed checksum list alone cannot serve as its archive signature. Plan Developer ID signing and notarization for distribution. |
| Windows portable EXE | Use a separate verified helper after the desktop exits. Stage beside the existing executable. Use [ReplaceFileW](https://learn.microsoft.com/en-us/windows/win32/api/winbase/nf-winbase-replacefilew) with a backup and handle partial failures. Defer if another process holds a file. Offer the existing **Update command** for a separately installed CLI. |
| Linux AppImage | Resolve the original writable image outside its mounted filesystem. Check the installation identity, preserve executable permissions and keep a backup on the same filesystem. |
| Debian package, ZIP, Cargo or source | Show the matching package or install instructions. Leave upgrades to the owner of that installation. |

The first installer should handle one platform end to end. Keep a manual
fallback for read-only locations and installations that need elevation.
A macOS CLI link continues to work when the bundle stays at the same path.
Do not replace a running daemon, stop a shared session or modify an unrelated CLI.

### 3. Quit, recover and test

Run the normal close checks before handing off. Defer while a board operation,
recording, build, parameter write or unsaved edit blocks closing. A cancelled
quit cancels the handoff. A crash must never count as consent to install.

Keep a recovery record and the previous version until the new desktop
confirms its first successful launch. On replacement or startup failure,
restore the previous build and show the reason. Avoid retry loops. Test
interrupted downloads, duplicate manifest entries, bad signatures, wrong
architectures, downgrades, disk full, locked files, an interrupted swap,
a failed relaunch and a running recording. Rehearse upgrades with two
disposable builds and a separate test key before enabling each format.

## Native menus and dialogs

Use RXUI's [native menu commands](https://github.com/hxyulin/rxui/blob/6514bccb0fa177c7da417af55165754ee6e6fc98/crates/rxui/src/menus.rs)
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
| Help | Welcome to Verlet, Documentation, About and Check for updates… outside macOS |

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
