# Desktop application

[Install the desktop app](install.md) for macOS, Windows or Linux. This guide covers alpha.2.

## Start a session

On first launch, choose **Start guide** to [compare a simulated motor's speed with its target](desktop-startup.md#guided-motor-demo)
or **Skip to Home** to explore on your own. Later launches resume your last
shared session or open **Home**.

Choose **Open file…** (⌘O on macOS, Ctrl+O on Windows and Linux) for a recording,
[workspace](workspaces.md), [experiment](tuning-experiments.md),
[parameter set](parameter-sets.md) or firmware ELF. The desktop accepts
the same files as launch arguments. Opening a file never connects to a
board or applies a parameter change.

Verlet assumes you trust the hardware and firmware. The build ID check
helps catch a different problem. If the ELF and running build differ,
the same address can refer to a different variable or type.

## Resume your work

Use **+ → Home** to return without closing tabs or stopping a recording.
Choose a tab to resume it. **Recent** remembers the last ten workspaces,
experiments and recordings. Removing an entry leaves the file alone.

Verlet saves the active layout every ten seconds and when leaving the tab
for Home or quitting. **Recent** restores charts, watch selections, formulas,
time span and panel positions for an unchanged workspace or recording.
Open the original through **Open file…** to start from the file itself.

**Open last layout** keeps one untitled live layout for use with another source.
The app never overwrites a workspace while saving a layout.

On startup Verlet rejoins only the exact shared session you were viewing.
Closing a tab or returning to Home cancels that automatic rejoin. If the
session ended, pick a source again. A private board connection always
requires Connect. No draft gains, sharing permissions, recordings or
board commands restart.

When you reopen a layout, **Connect** searches for the probe that served it
last and selects that exact probe. If it is missing, choose one yourself.
The probe serial stays in your local settings and never enters a workspace
file. The access mode returns to the default. Turn off **Remember files and
layouts** in Settings to clear this history and stop saving it.

### After a lost link

**Reconnect** opens the same probe, chip and clock again. It restores the
tab's watches, charts, formulas, panels, time span, parameter drafts and
console text. Chart histories start over. RAM edits need to be enabled
again, and you start the console and any recording yourself.

A saved workspace reconnects directly while its ELF is unchanged. If the
file changed or a watch uses a manual address, the
[workspace review](hardware-workspaces.md#open-a-bench) opens first.
**Reconnect in Debug** repeats a Debug attachment, which can halt the core.

Verlet reconnects by itself only when it can check that the same firmware
still runs. It checks the following conditions.

- The link broke without a request from you. A reset, a flash, **Disconnect**
  or a firmware restart never starts it.
- The session confirmed the [build ID](firmware-identity.md) of its ELF.
- The probe reports a serial number and used the default access mode.
- This window attached the board. A session of the service also needs the
  service to be still running.
- The saved workspace needs no address review. Automatic attempts use the
  ELF already open in memory, even if a new build has appeared on disk.
- No chart is frozen, and the tab holds no trigger capture, pinned trial or
  task timeline.

It tries five times, after 1, 2, 4, 8 and 15 seconds, and waits while a
dialog is open or a recording is being saved. The session bar shows
**Reconnecting 2 of 5**. Choose **Stop** or freeze the charts to keep the
present data. A different build ends the tries at once. After the last try,
the error stays and **Reconnect** starts a new attempt. A link that breaks
again within 30 seconds continues the same count.

The build ID identifies the firmware. It cannot tell apart two boards that
run the same build. Choose **Stop** before you move the probe to another board.

## Settings and updates

Open **Settings** to [install the CLI or check for updates](desktop-cli.md).
In a narrow session window, look under **⋯** in the session bar.
The standalone macOS and Windows apps bundle the matching command.
On macOS and Windows the native File, Edit, View and Help menus follow the active
tab. Use ⌘, on macOS or Ctrl+, on Windows and Linux to open Settings.
See [desktop startup](desktop-startup.md) for settings and planned updates.

## Board tools

With the `mock` feature, [try these tools on a simulated STM32H723VG](mock-profiles.md#try-board-tools-without-a-probe).

Build from this checkout. On a connected tab, open **Board** in the session
bar and choose an action. The menu groups the actions by their effect on
the core. The session owner runs the command, even when the service owns
the probe. For a free probe, choose **Connect → Board tools** instead.

Wherever the board connection or tools dialog offers **Open ELF…**, you
can also drop a firmware file on the dialog. The file needs no extension.
Dropping it selects the image. Connecting, flashing and resetting still
require a separate action. Choose **Reload ELF** after an external rebuild.
To [build from a project](firmware-builds.md), choose **Build…**.
The build selects an ELF and leaves the running board alone.

1. Choose an action. For a free probe, also select the probe, exact chip and
   SWD clock. Check the physical board too. A probe serial number identifies
   the adapter.
2. On a live board, **Reset**, **Reset & halt**, **Run**, **Read faults** and
   **Inspect core** open the final confirmation directly. For other actions,
   fill in the requested settings and choose **Review**. Check the session ID and target.
   Check the effect on execution and, for **Flash & run**, every sector to
   erase. An erase can remove a bootloader or settings outside the image.
   If a build replaced your ELF, choose **Reload ELF** and review again.
3. Choose the named action to execute it. Keep the probe and board connected
   until the result appears. For a free probe, **Return to SWD** keeps the
   probe, chip, clock and ELF selected.

For repeated builds, check **Skip review** before choosing **Flash & run**.
After a successful flash, Verlet adds a **Flash & run** button beside
**Review** for that ELF path, probe and chip. Each click checks the new
image. Different erase sectors, a change to boot code coverage or a
suspect reset vector bring the review back. Expand **Memory map and reset
effects** to inspect individual addresses.

Verlet remembers one shortcut. A probe serial identifies the adapter, so
check which board is connected before flashing. A free probe and a live
session use separate scopes. Shared hardware sessions and probes without
a serial number always require review. Choose **Settings → Advanced →
Saved flash review → Always review** to forget the shortcut.

Stop recording before changing execution or flash. You can inspect during
a recording. The file includes successful fault reads, core captures and
backtraces. A halt can leave a gap in the signal data. During replay,
choose **Core** to [review the reports](recording.md#recorded-core-captures).

On hardware, **Reset**, **Flash & run** and **Run** after **Reset & halt**
end the old session for every client. A desktop that opened the probe tries
to reconnect after success. It starts new histories, restores compatible
watches and charts and discards old write permissions. After a different
build, it resolves ELF fields again and skips manual addresses. Review
missing inputs before tuning. A joined tab needs a new session from the
owner. If reconnect fails, check the board and reconnect through SWD.
A reconnect failure alone is no reason to repeat a flash.

**Flash & run** erases the listed sectors, programs the reviewed bytes,
verifies them and resets the board. **Verify** compares the ELF with flash
without stopping the core. **Reset & halt** leaves the core stopped.
Choose **Run** to resume it. See [board control](board-control.md).

**Read memory** shows up to 4096 bytes from RAM or flash. **Read faults**
decodes the current fault registers. Both leave a running core running.
**Read register** reads one named peripheral register on a supported part
(currently STM32H723VG). Check its address and width first. Reading a
register can clear flags or consume FIFO data.

**Inspect core** and **Backtrace** can halt the core while copying state.
The result tells you whether it resumed. **Backtrace** uses the selected
ELF and reports where unwinding ended. For larger reads or a capture that must never halt a running core, use the
[inspection CLI](debug-inspection.md).

## Connect a board

```sh
cargo run -p verlet-desktop
cargo run -p verlet-desktop -- firmware.elf
```

For a [serial board](guide.md#connect-over-serial), choose **Connect → Serial → Verlet runtime**.
Enter the port and the firmware baud rate, then choose **Connect**.
The desktop opens a private, read-only service session and shows the
catalog from the board. Pick a signal to read or watch. Close the tab to
release the port. Hover over **Private service** or **Joined service** in
the session bar to see the control tick, frame errors and sample drops.

For an existing CLI attachment, choose **Connect → Join session** and
select the running target. This works for both serial and SWD.

For a new SWD connection, follow these steps.

1. Choose **+ → Connect a board…** to list probes. Opening an ELF indexes it
   offline and shows **Not searched yet**. Choose **Find probes** when ready
   to enumerate USB probes.
2. Select the probe and enter the exact probe-rs chip name, for example
   `STM32H723VG`. The line below the chip sums up the access mode, SWD
   clock, RTT and probe owner. Expand it to change them. The default
   [MEM-AP attachment](probe-rs.md) avoids initializing core debugging.
   **Debug** may halt cores and clear breakpoints. Its warning stays visible
   when the options are collapsed. Verlet never switches modes on its own.
3. Optionally choose **Open ELF…** or **Build…**. Choose **Connect**.
   The session opens without watches. With an [SDK image](firmware-sdk.md#find-signals-from-the-host),
   the Browser lists its declared signals and parameters. Without an ELF,
   you can use board tools or add a raw address.
4. **ELF has a build ID** describes the file. **Build matched** means
   the board reported that ID and its heartbeat advanced.
   **No build ID** means Verlet cannot match this ELF to the running
   firmware. Use the ELF you flashed. **No ELF** means no image is open.
   Hover over **Build matched** for the [running identity](firmware-identity.md)
   and the last heartbeat check. Use **Sets** in Tuning to
   [save, compare and restore tuning values](parameter-sets.md).
5. For other fields, choose **Symbols from ELF…** in the filter menu of the Browser. Expand a root or
   press Enter in the search box to [find fields](hardware-workspaces.md#symbol-browser).
   Check the physical member, type and address. Selecting a union arm chooses
   an interpretation of its bytes. **Watch** adds all checked fields,
   including filtered ones. **Plot** also places traces. Choose **Options…**
   to change names, units, rates or chart placement before adding them.
   Use **Raw address…** for a typed RAM address and the
   [CLI](guide.md#read-and-watch-a-board) for pointer chains.
   **Record** snapshots the current watches, so start a new recording to
   include later additions. Recordings preserve the address and type, plus
   the ELF fingerprint and physical path for selected fields.

The inspector identifies [direct fields and mirrors](signal-declarations.md)
alongside the address. Open the matching ELF with full debug information.
Unavailable direct fields leave the other signals usable.
For one selected scalar, **Enable RAM edit** adds a [parameter](parameter-tuning.md#edit-a-scalar-in-ram)
and selects it in the Browser.
This grants direct write access for the current session, including to
shared clients. Only **Write to target** sends the edit.

Choose **Workspace → Save as** to keep the chip, SWD clock request and
physical signal definitions. Reopening a [hardware workspace](hardware-workspaces.md)
lets you review a rebuild and connect several watches at once.

If **Refresh** loses the selected probe, Verlet waits for that probe or
an explicit selection. A failed **Reload ELF** clears the old image and
its RTT address. Reopen the ELF after the build succeeds.

If the probe can read RAM but no firmware ID appears, use **Board tools**
to verify the flashed image against the ELF. If they match, check the core
for a [startup fault or stall](debug-inspection.md). A matching ID with a
stationary counter instead points to the loop that publishes the heartbeat.

If the link ends, the session bar shows **Link lost**. The charts, watches
and drafts stay. In an unsaved tab, **Reconnect** opens the same probe again
with the same chip, clock and access mode. It starts the watches again and
reads the ELF again in case of a rebuild. A saved tab opens its
[hardware workspace review](hardware-workspaces.md) first. A
watch that the new ELF does not declare stays unresolved. Direct RAM edits
need **Enable RAM edit** again. A joined session belongs to its owner, so
the tab offers to join it again instead.

The session bar shows the driver-reported SWD clock and counts missed
samples across the tab's watch rows. Replacing a watch starts a fresh
count. The [clock selector](probe-rs.md#swd-clock-and-polling-rate)
controls SWD in kHz. Each watch requests a separate polling rate in Hz.

Click the SWD clock in the session bar to expand [probe diagnostics](probe-rs.md#probe-diagnostics).
The panel shows driver and batching status, payload throughput, host read
busy time and effective versus requested Hz for each shared watch. Click
the clock again to collapse it. Watches and recording continue throughout.

## Find a live signal

The **Browser** lists signals, parameters, procedures and session actions
in one tree. The filter button beside the search field narrows it to
**Signals**, **Parameters** or **Session**. A value can appear under several
filters. For a probe session, **Symbols from ELF…** in the same menu lists the
symbols of the ELF.

Signals with the same path share one heading, such as `drive.rr`. Click the
heading to fold its rows. A folded heading shows how many rows it hides.

Use Cmd/Ctrl+F and search by capability ID or display path. Matches appear in
one list without headings, including record fields inside collapsed branches.
Matches with the same name show their path. Down selects the first match.
Choose **Show more** after 200 matches to load the next results. For an array, expand a page
of 64 elements or enter an index directly, such as
`motors[83].speed`. With a variable-length array the declared bound tells
you which indices are possible. A particular sample can be shorter.

Click a branch anywhere on its row to expand or collapse it. Select a row
to see its value and **Plot** below the tree. The arrow beside the name shows
the other controls. They start hidden when the panel is short. Click the chart
icon at the start of the selected row to plot it. Click the trace color there
to hide the trace. Browsing never reads the target. **Read once**, **Edit in Tuning**, **Watch** and **Plot** each start the work
they name. The info button beside the name opens **Signal details** with
the available operations, sample rates and memory address when known.

Two signals can share the same display path. Their rows then show the
capability ID. The copy button beside the name gives the exact
reference that the CLI takes, such as `motor.state --select speed`. The
[capability tree](capability-tree.md) keeps each field attached to its declaration. Hiding a branch or changing
the search or filter leaves its watches, chart history and drafts in place.
Clearing the search restores the open branches and headings, the scroll position and
the selected row, unless you chose another row.

| Key | Effect |
| --- | --- |
| Up, Down, Home, End, letters | Move through the rows |
| Right, Left | Open or close a branch |
| Space | Plot the selected signal, or hide its trace |
| Enter | Move from a row to its details |
| Escape | Leave the details, or clear the search. Drafts stay. |

## Inspect a session map

The **Session** branch at the end of the tree lists what this connection
offers besides values. Select a row to see its details, the reason a control
is blocked, or a shortcut to its panel. A session without signals opens on
its CAN or console row.

- **RTT console** and **Serial console** show whether **Start** can run and
  whether this window is reading. **Tasks** shows whether the session's
  trace reader is free.
- **Probe**, **Link** and **Firmware** show the diagnostics the owner
  collects for this attachment.

Opening the [map](session-map.md) leaves the target untouched.
**Unchecked** means the first **Start** will ask the device. If another
client starts a task trace, this window disables **Start** until that
client stops. The window doing the capture keeps its **Stop** button.

## Browse peripherals

A probe session on an STM32H723VG adds a **Peripherals** branch to the
Browser. It appears under the **All** filter, between the signals and
**Session**. A session whose firmware
[declares its peripherals](firmware-sdk.md#name-the-peripherals-of-an-stm32)
lists those instances first and opens their metrics.

- A metric such as **Driver overrun reports** is a link to a signal. Select it
  to read, watch or plot that signal. The watch belongs to the signal, so it
  also shows at the signal's own row.
- **Possible routes** holds the pins and DMA requests that the chip offers the
  instance. It does not say which ones this board or build uses.
- **Interrupts** names each vector and its number.
- **Registers** shows each register's offset, access and fields. It has no
  value, because the desktop does not read peripheral registers.
- A problem row names a declaration that failed a check. The signals still work.

Searching for a pin, an instance or a register finds chip resources next to
signals. Browsing the branch reads nothing from the target.

Declared instances need a session opened with the SDK catalog from the ELF.
A restored workspace or a raw-symbol session shows the chip
resources only. Serial sessions and replays have no Peripherals branch.

## Inspect CAN traffic

Load the SDK catalog from an [instrumented ELF](can-observer.md) or join
its daemon session. Choose **Session → CAN** in the browser. The CAN panel
docks beside Analysis. Select an observer and choose **Start** to read it
or **Record…** to start a reader that saves a new MCAP. **Stop** affects
only this reader. Closing the tab ends its capture. In a service session the
service writes the file.

The inspector keeps the latest 1,024 events. Filter by hexadecimal ID or
choose **By ID** for the latest frame per identifier. Standard and extended
IDs stay separate. Hz uses the last two target timestamps for that ID.
Drag a column divider to resize it. Scroll sideways to see columns that
do not fit in the pane.
Green marks bytes that changed since the previous frame. A gap or restart
breaks both comparisons. A length of `8/12` means the observer saved eight
of twelve bytes. `ESI?` means the driver did not report that bit.

Filtering leaves the recording intact. Use **Open…** to replay it. The
playhead follows host receipt times while each row shows target time.
The [CLI and MCP](can.md#frames-recorded-by-firmware) can read the same
observer concurrently.

## Read a raw serial console

Choose **Connect → Serial → Raw console**, enter the port, check the baud
rate (115200 by default) and choose **Connect**. For an existing
[CLI capture](guide.md#read-a-raw-serial-console), use **Connect → Join session**.

Open **Console** and choose **Text**, **Hex** or **defmt**, then **Start**.
In a narrow Console pane, open **More** for controls that do not fit.
For defmt, supply the matching ELF with **ELF…**. The port carries no
firmware identity. The daemon receives bytes from connection time, even
while the panel is stopped. Each **Start** replays the last 64 KiB and
then follows the stream. **Stop** ends only this reader. Close a private
session or detach a CLI attachment to release the port.

## Read an RTT console

In **Connect → SWD**, open the running firmware ELF. When Verlet finds
`_SEGGER_RTT`, enable **RTT** to use its address. If the symbol is missing,
check that the ELF matches the running firmware. For a known control block
in RAM, enable **Settings → Manual RTT addresses** first. Expand the
connection options and enable **RTT**, or choose
**Advanced · Manual address** when reconnecting. The [firmware must initialize RTT](guide.md#read-an-rtt-console).

Choose **Connect**. The **Console** tab appears beside **Watches**.
An RTT session without signals opens the console in the main pane.
You can also [join a CLI session](#share-a-probe-with-the-cli) created with
`verlet attach --rtt`. If the Browser shows **RTT console · Off**, the session
owner can choose **Reconnect…** after stopping any recording. Reconnecting
restarts the session for all its tabs. Watches resume with fresh history.
Enable direct RAM edits again if needed. The console waits for **Start**.

1. Select an up channel and **Text**, **Hex** or **defmt**. Open **More**
   if the format buttons do not fit. The desktop
   selects defmt when it finds a format table. On a joined session, choose
   **defmt → ELF…** to supply the matching file locally.
2. Choose **Start**. The probe owner advances the channel's read offset in
   target RAM. It leaves channel modes and down channels alone. Each reader
   starts at the oldest byte still in the session's 64 KiB channel history.
3. **Freeze** holds the display while reads continue. **Stop** ends this
   reader. The panel keeps the newest 2,048 lines, newest first. **Copy**
   puts them on the clipboard in time order. **Clear** empties the display.

The workspace remembers panel placement. Enable RTT again when reconnecting.
MCAP recordings omit RTT output. To save the byte stream, use
[the CLI's raw output](guide.md#read-an-rtt-console).

## Share a probe with the CLI

By default the desktop opens the probe itself. **Use the Verlet service** in
the SWD connection options changes that choice for this connection. It does not change an open tab or
save consent in a workspace. The session bar identifies a service tab.
Hover over the label to see its session ID.

- **Private service** starts a new attachment. The desktop can start the daemon
  without a separate CLI installation. Other processes cannot list this
  attachment. Closing its last tab releases the probe. Use this path for
  offline ELF selection, hardware workspace restore and adding symbols.
- **Joined service** opens a running session created with `verlet attach`.
  Choose **Connect → Join session**, select the target and choose **Join**. **Refresh** updates the list. Closing or
  disconnecting the desktop leaves the CLI session running. The tab shows
  the catalog as it was when you joined. It does not have the owner's ELF.
  Close and rejoin to see signals added by another client.

To try a shared session from this checkout, build the CLI with the PI demo.

```sh
cargo build --locked -p verlet-cli --features mock
session=$(target/debug/verlet --mock --target pi-demo attach)
cargo run --locked -p verlet-desktop -- --session "$session"
target/debug/verlet detach "$session"
```

While the window is open, plot `motor.state.speed` and edit `motor.config`. From a second terminal use `verlet sessions` to find
the ID and `verlet journal --session ID --jsonl` to follow new writes.
Use matching builds for the client and service. An older running daemon
may lack the session status request.

**Record** uses a [daemon job](recording.md#record-a-shared-session) on both
kinds of service tab. It stops if the desktop connection closes. Files
started with `verlet record --session` can keep recording after the app exits.
A service tab can edit RAM only if you chose **Enable RAM edit** when you
connected it. Service tabs also support declared SDK parameters. The [desktop sharing switch](desktop-ipc.md) controls access
to desktop views independently. A CLI-created session stays available to
other processes running as the same user even with that switch off.

## Run the mock window

```sh
cargo run -p verlet-desktop --features mock
```

On Home choose **Try demo**. This uses the same [demo target](../crates/verlet-core/src/demo.rs)
as the CLI and adds `drive.status` for the [States view](states.md) and joint
angles for the [Model view](model.md), which requires the `experimental-model`
feature. It opens no USB devices. The two plots show fields from one
100 Hz telemetry stream. Choose **+ → Demo** to open another independent session.

Choose **+ → PI tuning demo** to [tune the controller](parameter-tuning.md).
Choose **+ → Mock profile…** to open a [mock profile](mock-profiles.md).
When the first complete trial appears, choose **Pin trial** below the
speed chart. Open `motor.config` in **Tuning**, change a gain and choose **Write to target**. The
[comparison strip](parameter-tuning.md#compare-with-a-pinned-trial) shows
the reference and the latest complete trial. The standard demo exposes
read-only gains.

**Settings → Appearance** switches all tabs between **System**, **Light**,
**Dark** and **High contrast**. Verlet remembers your choice. **System** follows the OS
appearance and high contrast settings. Workspace files keep their trace colors across themes.

RXUI exposes the native controls through AccessKit. In the Symbols tree,
expand a branch or activate a readable field to toggle its check. Use the
field's full name and checked state when navigating with assistive software.
Only mounted rows appear in the tree. Search or scroll to bring more into
view and look up controls again after filtering. In **Options…**,
each ID, unit and rate input names the field it edits.

Focus a chart for its visible trace names, clock and time span. Each trace's
description includes its sample or gap information when available. The
Watches table shows the latest live values even when the chart is frozen.

- Use Cmd/Ctrl+F to search the Browser. Try `config.kp` and **Read once**,
  or `sim.counter` and **Plot** to see an exact 64-bit counter.
- Select a watch name to edit its binding and rate. **Update watch** appears
  after a change. It restarts the reader and writes nothing to the target.
  Try `mock` at 50 Hz on speed to compare host polling with target telemetry.
  A successful edit starts fresh history for that watch and returns to live view.
  Split the signal out of any overlays before switching clocks. A clock
  change clears chart undo history for that tab.
- The time window menu shows the current span. Choose 1, 2, 5 or 10 seconds.
  Each watch shows a trend over that span. Trends stay live while the chart
  is frozen. Amber marks gaps and red marks failed watches.
- Hover to compare samples. Scroll over a trace to zoom or drag to pan.
  Both actions freeze the view. **Live** resumes following the source.
  Space toggles freeze when a plot has focus.
- Toggle all placements of a signal with the eye button. Stop its reader with the square button.
  Remove the row with the cross. **Board → Disconnect** retains the final history.
  Closing a tab releases its readers. Other tabs on the session keep running.

Watch rows and chart legends use the shortest distinct suffix across the
tab's signals. Filtering the browser keeps labels stable. Hover for the
full path. A custom trace label takes precedence in that chart.

Run the model and reader tests with `cargo test -p verlet-desktop --features mock`.
The rendering and interaction test requires a GPU adapter and system fonts.

```sh
cargo test -p verlet-desktop --features mock --locked -- --ignored native_ --test-threads=1
```

## Share a desktop snapshot

Choose **Share → Copy snapshot** to copy the selected tab as JSON.
This reads the desktop model without opening a connection, polling a
target, freezing a chart or starting a calculation. Review the text before
sharing it. It can include signal names, values, formulas and diagnostics.
The desktop only writes to the clipboard on request.

For a flat trace, compare the following fields.

- `source.frozen` and `source.watches[].latest` describe the live tab and
  its watch table. Use `key` to match a watch to its chart traces.
- `charts[].traces[].window.displayed` is the chart readout at the cursor,
  replay playhead or live edge. Check its timestamp and event kind. A gap
  has a reason and missing count. It never supplies a replacement value.
- Each window counts samples, gaps, invalid results and warm-up events.
  `truncated` flags an incomplete window on the driver timeline.
  Hidden charts and traces have no window summary. A missing binding
  carries an `unavailable` message. A derived result awaiting its first
  calculation has no window yet.

Replay positions use elapsed recording time. Each chart reports the
corresponding playhead on its source clock. Compare sample times only
within the same clock and run. Offline tabs report chip and review counts.
States and Model tabs identify the selected page without exporting scene
geometry or a state timeline.

The [Rust snapshot types](../crates/verlet-inspect/src/snapshot.rs) read
the versioned JSON with `serde_json::from_str::<verlet_desktop::snapshot::Snapshot>`.
The schema is `verlet.desktop.v1`. Timestamps, sequence numbers, missing
counts, wide integer values and floats use strings. A sample value such as
`{"type":"u64","value":"18446744073709551615"}` keeps its original width.
Use [MCAP](#record-and-replay) for full histories.

For repeated inspection, turn on **Share → Share all tabs with local apps**.
Programs running as your user can select tabs, pause views, add watches,
edit charts and apply live parameter changes. [Prepared actions](desktop-ipc.md#prepare-an-action-for-review)
ask you to confirm changes to existing watches, triggers, recordings and
workspace files. You choose the destination for each file. Clients can read every current
and future tab, including [captured chart history](desktop-ipc.md#query-captured-history),
diagnostics and latest watch values. Turn the switch off to stop access.
Sharing starts off each time you launch Verlet. See the [CLI and MCP setup](desktop-ipc.md).

## Record and replay

Choose **Record** in a live tab and select a new file. The suggested name
holds the target and the UTC time. Verlet never replaces a file. If the name
is taken, the dialog opens again with a free name. Verlet snapshots the
active watch list, including hidden rows. You can change plots, edit watches
and switch tabs during capture. Choose **Stop** in the session bar to finish
the file. The square button on a row stops only its display reader.

A red dot marks each watch that the file holds. The list is fixed when the
recording starts. If you add a watch or change its rate or source, the
session bar shows **1 not recorded**. If you stop or remove a recorded
watch, it shows **1 still recorded**. Hover over either one for the names, or
over **Stop** for the recorded list. To record the present watches, stop and
start a new file. A recording that ends with a lost link keeps its saved
part and never resumes on its own.

One capture can run at a time. Stop it before disconnecting or closing the last tab on its session.

**Starting…** means the writer is opening the file. **Gaps** means some
samples were missed. Hover over Stop to see how many. On quit, Verlet waits
for the recorder to finish and stays open if saving fails. If you open an
interrupted watch recording, choose **Recover copy…** to [save the complete
checkpoints](recording.md#recover-an-interrupted-recording) in another file.

Drop one MCAP on the main window with dialogs closed, choose **+ → Open
file…** or launch directly into a read-only file tab. On native Wayland,
use **Open file…** and **Open ELF…** because file drops are unavailable.

```sh
cargo run -p verlet-desktop -- run.mcap
```

- Search recorded signals and select a field to show or hide its plot.
  For recordings with [ELF paths](elf.md#compact-member-names), search
  by the recorded name, compact path or physical path. Older recordings
  still use their recorded names. Opening a file never needs the ELF.
  The first two scalar fields start visible. Scroll over a plot to change its
  time range. Hover to inspect the nearest sample or gap.
- **Tuning** lists the parameter writes that the file holds, with the old
  value, new value and result. Select one to seek to it. Marks above the
  timeline show the same times.
- **Play** follows host receipt time at 0.25× to 4× speed. Plots use each
  source's clock. Drag the timeline to pause and seek. **Previous** and
  **Next** move between distinct recorded timestamps.
- Seek to a point and set **In**, then set **Out** at a later point.
  Choose **Loop** and **Play** to repeat the interval.

The [recording guide](recording.md) describes file compatibility and limits.
The desktop expands up to 4,096 recorded fields. Each visible field
displays at most 10,000 observations at once.

## Inspect tasks

The [task timeline](task-timeline.md#shared-view) shows when each Embassy
task waited and ran. It needs firmware built with
[task profiling](../crates/verlet-embassy/README.md#task-profiling).

### In a recording

Open an MCAP that holds a [task trace](recording.md#task-traces). Try
[tasks.mcap](../crates/verlet-web/fixtures/tasks.mcap).

```sh
cargo run -p verlet-desktop -- crates/verlet-web/fixtures/tasks.mcap
```

- A file with only a trace shows the timeline and the transport.
- A file with signals and a trace shows the charts above the timeline.
  **Tasks** in the transport hides the timeline.
- The white line is the newest task event that the recorder had written by
  the playback position. **Play** and the slider move it.
- Scroll to zoom, drag to pan and Shift-drag to measure. Click a task for
  its poll, wait and response statistics. With a measure range, the
  statistics cover that range and add utilization.
- A hatched band marks events that the target dropped. Spans cut by a loss
  fade out and stay out of the statistics.

### On a live board

A [daemon session](daemon.md) on a serial link can deliver the trace.
Connect to it, choose **Tasks** in the session bar, then **Start**.

- **Start** clears the timeline and begins reading. Watches keep running.
- **Live** follows the newest event. Drag to look back. Choose
  **Live** again to return.
- **Stop** ends the capture. The timeline stays for inspection.
- The timeline keeps the newest 200,000 records. At that limit it drops
  the oldest half, and the header says how many records it shows.
- Closing the timeline, disconnecting or closing the tab ends the capture.

The daemon serves one task trace reader per session. If the CLI or another
window reads it, **Start** reports that the trace is busy. Stop the other
reader and start again. A session on a probe or a local link shows no
**Tasks** button. A read that fails ends the capture, keeps the events
received so far and shows the error beside **Start**.

A worker thread reads the daemon and reduces the events. It waits 20 ms
after an empty read and hands the window new lanes at most every 100 ms.
The [task tests](../crates/verlet-desktop/src/tasks/tests.rs) cover the
capture with a scripted source, both example files and the rendered
controls.

## Compare recorded trials

Open the [saved comparison](examples/pi-gain-step.verlet-experiment.toml)
from this checkout. Keep the [PI demo recording](examples/pi-gain-step.mcap)
beside it. You can inspect both runs without a board, daemon or mock build.

```sh
cargo run --locked -p verlet-desktop -- docs/examples/pi-gain-step.verlet-experiment.toml
```

To build the comparison yourself, open the MCAP and choose **+ →
Compare recorded runs…**. Select `motor.state.speed` as the response. You can also
click the speed trace name and choose **Compare runs**.

The controller resets every 1.5 seconds while the command stays at
10 rad/s. Verlet aligns the runs by the recorded `trial` counter. Choose
**Baseline** for trial 1 at 1.50 s and **Candidate** for trial 3 at 4.50 s.
These are target times. Trial 2 spans the gain change at 3.57 s, so it
cannot represent either setting. Choose **Details** to inspect the samples
and **Adjust** to change how Verlet finds steps.

Both complete trials contain 150 samples at 100 Hz. Increasing `kp` from
0.5 to 1.8 with `ki` fixed at 10 cuts settling time from 1,050 ms to
360 ms. Overshoot falls from 15.31% to 0.46%. Rise time changes by only
1.2 ms, less than one sample interval. Verlet estimates the crossings
between samples. See [tuning experiments](tuning-experiments.md) for the
measurement rules and exclusions.

## Arrange panels

A wide window shows Browser, Analysis over Watches, and Tuning side by side.
Below 1200 points Browser and Tuning share one pane as tabs. The default
follows the window. Once you move or resize a panel, your arrangement stays
at every width. A workspace saved before Tuning had a panel opens with it
beside the Browser.

Drag a **Browser**, **Tuning**, **Analysis**, **Table**, **Watches** or **Console** tab by its title. Drop on the
highlighted edge of a pane to split it or in the center to group the panels
as tabs. Drag a divider to resize. Drag a tab along a header to reorder it.
If the layout is wider or taller than the window, scroll to reach the other
panels. During a drag, hold the tab near an edge to scroll in that direction.
Press Escape to cancel. The session bar stays above the panels.
While Analysis has no other tab beside it, its pages and chart tools share the
row of its title. Beside another tab or in a narrow pane they take the row below.
Replay has Browser and Analysis, and Tuning when the file holds writes.

The browser button at the start of the session bar hides a standalone Browser or selects its neighbor in a
tab group. **Panels** in the session bar shows and hides every panel.
Switching panels keeps watches, recordings and parameter drafts intact.
**Panels → Reset panels** restores the default arrangement in this tab.

Choose **Workspace → Save** to keep the arrangement in the workspace file.
Live and replay layouts are independent. The charts, States and Model pages
move together inside Analysis. See [workspace storage](workspaces.md#shared-layout-fields).

## Arrange charts

Drag a Browser signal into **Watches** to sample it without plotting.
Drop it on a chart to add a trace, or on **+ Chart** or the empty chart
area to start a chart. A label follows the pointer and shows the proposed
axis or why the signal won't fit. A live drop reuses a running watch.
You can also drag a watch name or a recorded field onto a chart.
To reach a chart offscreen, hold the signal near the edge of the chart
area. Press Escape to cancel the drag.

Use the arrow on **Plot** in the Browser, Tuning or Symbols
to choose a chart or create one.

Drag a legend name onto another plot to move that trace. Hold Alt
(Option on macOS) or Control to copy it. Use the curved arrow to undo.

- **+ Chart** creates another chart from a watch or recorded field.
  **+ Trace** adds one to the selected chart. Type to filter, then use
  Tab and Enter to select a result. Escape closes the picker.
- The picker shows the proposed axis. Matching units share the range
  of their visible samples. A different or unknown unit needs its own
  axis. For a third scale or a different clock, use a new chart.
- Move over the plot to compare values near the pointer. Hover over a
  trace name for its full value, sample time, clock and pending input.
  Scroll the legend horizontally when the traces exceed the chart width.
- Click a colored line to hide just that trace. Click the name for
  **Solo**, **Move or copy…** or **Remove trace**. Choose **Move** beside
  **New chart** to split a trace out of an overlay.
- Click the pencil in the trace menu to change the name and color.
  Pick a swatch or type a [trace color](workspaces.md#trace-colors) in
  hex, RGB or HSL. Enter applies both fields together.
- On a running raw trace, choose **Trigger…** from the name menu. Set a
  rising or falling edge and the time to keep on each side, then choose
  **Arm**. The tab [freezes on the crossing](charts.md#capture-on-a-trigger)
  while acquisition and recording continue.
- Drag a chart title above or below another chart to reorder it. Drop
  it to the left or right to put two charts in one row. Narrow windows
  stack the pair until there is room again. Double-click a title to
  maximize or restore the chart.
- Drag a divider or focus it and use the arrow keys to resize. Double-click
  it or press Enter to equalize heights or widths. A workspace saves the
  arrangement.
- The chart menu also lets you place charts side by side, move one up
  or down, resize, maximize, duplicate, rename or remove it. Clear a
  name and choose **Set** to restore its default.
- A stopped trace stays at its original timestamps. In a moving overlay it
  eventually scrolls out of view. Split it out to see its final window.

Moving, copying or removing a trace keeps its watch running. Removing a watch removes its traces from all charts and undo history.
Each tab holds up to 32 charts, 64 placements, 32 visible signals and
64 undo steps. Save raw layouts before closing the tab.

## Inspect states

Choose **States** above the charts to see bools and integer codes as value
strips, step between their changes and check sample intervals and gaps.
Choose **Watch** next to a live signal to start its timeline. Use **+ State**
to watch another. Integer measurements with units stay in Charts.
Charts and strips share the selected time on each source clock. See
[state history](states.md).

## Transform a trace

Click a numeric trace name in a live chart or recording and choose
**Transform**. If the cursors are active, choose **Done** first. A preset
opens the formula editor. Adjust the expression and name, then choose
**Add trace** or **Add chart**. Choose **New chart** to split an overlay.

- **Mean · 100 ms** overlays a trailing sample mean. **Residual · 100 ms**
  plots the input minus that mean in a new chart. Both need 100 ms of
  uninterrupted history. A gap restarts the window.
- **RMS · 250 ms** shows the root mean square over the last 250 ms.
  It keeps the input unit and needs an uninterrupted window.
- **Derivative** divides the change by elapsed source seconds.
  Speed in rad/s gives acceleration in rad/s². Repeated or backwards
  timestamps break the curve.
- **Delta** subtracts the previous observation. **Absolute value** takes
  the magnitude and **Invert** negates the input.
- Convert between rad/s and rpm or between A and mA. For a wide integer
  counter, take **Delta** before **Convert to float** to keep small changes.
  Converting to float permits rounding before later arithmetic.

A result shares the input clock. Matching units share the scale. A new
unit uses the right axis if available. If the result will not fit, Verlet
creates another chart. You can transform a result again, measure it or
open **Frequency & spectrum**. For spectra, select an interval after warm-up.

Use **+ Trace** or **+ Chart** to reuse a result. Removing a trace keeps
its definition in the picker. Hiding the input keeps the calculation
running. Removing a live watch removes its dependent results, including
their undo history. Creating a transform does not start a watch.

### Write and edit a formula

Choose **+ Trace → Formula** to add a formula to a chart. **Inputs** opens or
closes the signal list without changing the draft.

1. In the demo, use **Transform → Mean · 100 ms** on the speed trace.
   Leave the name as `smooth` and choose **Add trace**.
2. Choose **+ Chart → Formula**. Enter `ripple` as the name. Select
   `speed` from the list, type ` - ` and select `smooth`. The picker
   appends each reference and returns focus to the expression.
3. Check the inferred type, unit and clock. The preview shows the driver
   above the draft. The two plots share a time window and scale their
   values independently. Choose **Add chart** to plot the residual.
4. Click the mean trace and choose **Edit formula**. Change `100ms`
   to `250ms`. Review the affected formulas and charts. **Apply** updates
   them together. **Duplicate** creates a separately named variant.

The formula name is a stable key. Rename a trace to change its legend.
To delete an unused definition, choose **+ Chart → Edit** beside its
name. Remove its placements and dependent references first.

When an expression combines timelines, choose **Use as driver** on the
input that sets the sample times. Click another row’s clock to switch drivers.
Each other input starts on **Exact**. For a value that holds between updates,
select **Previous** and enter a maximum age such as `15ms`. Check the
match counts and oldest held value in the preview. In **Measure → More**,
inspect the raw input value, source timestamp and age at A and B for
the focused trace. Try the
[tracking example](multi-input-formulas.md#start-with-tracking-error).

**Workspace → Save as** saves definitions, raw inputs and pins together.
For non-hardware sources it uses [version 2](workspaces.md#version-2) for single timelines and
[version 3](workspaces.md#version-3) for mixed timelines.
MCAP stores the raw observations.
Open the workspace on the recording to recompute the curves. See the
[expression reference](derived-signals.md#supported-expressions).

## Measure a time interval

Choose **Measure** to freeze live charts or pause replay. To start on a
particular trace, click its name and choose **Measure interval**. Shift-drag across
a chart to set both cursors directly. Live acquisition, **Latest** and
recording continue while the chart is frozen.

- Drag the blue A or amber B handle to a sample. Drag the shaded interval
  to move both. Focus a handle or the plot and use the left and right
  arrows to step through finite samples.
- Click another legend name to inspect the same interval on a linked
  trace. The strip shows signed Δt and Δy, extrema, mean and sample
  coverage. Read the actual sample times beside A and B. A gap or a
  cursor beyond the recorded extent can leave a reading unavailable.
- Click **Min** or **Max** to mark the first occurrence. **More** offers
  time midpoint, midrange and a table of the linked traces. The cursor
  reciprocal is 1 / |Δt|. It does not detect oscillations.
- Hover over **Min** or **Max** in the table for the full value and time.
  Click a metric to pin it below a chart. Click a pinned
  value to remove it. Pins use A–B during measurement and the visible
  window otherwise. Saving the workspace keeps the metric choices.
- Under **More**, name a point at the active cursor or enter a value
  for a horizontal reference line. Click a marker label below the chart
  to remove it. Each measurement session holds up to eight annotations.

**Done** clears cursors and temporary annotations and leaves the view
paused. **Live** resumes following. Playing or seeking a recording clears
the selection. Zoom preserves the source timestamps. To select another
part of a recording after zooming out, Shift-drag a new interval.

## Analyze a trace

Click a trace name and choose **Frequency & spectrum** for the visible window. To use a
shorter interval, Shift-drag across a plot, click the trace name to focus it,
then choose **Frequency** beside A and B. Analysis freezes the live view or
pauses replay. **Close** keeps the interval and leaves the view paused.

**Frequency** marks rising crossings in orange. The estimate needs four
crossings in one continuous segment. Try the demo speed trace with ten
seconds of history. The expected period is two seconds.

- Leave **Level** blank to use the midpoint of the minimum and maximum.
  **Hysteresis** sets the distance on each side of the level that the
  signal must reach. It defaults to 5% of the observed range per side.
- Increase **Min. separation** to ignore crossings too close together.
  Choose **Apply** to recalculate or **Reset** to restore the defaults.
- Check the markers against the waveform. Noise or a strong harmonic can
  add crossings. The estimate disappears when any period differs from
  the median by more than 15%.

**Spectrum** shows power density relative to the strongest nonzero-frequency
peak. Hover to read the frequency and power density of a bin. **Fit peaks**
expands the low-frequency end to show the listed peaks. **Full range**
restores all bins. A possible fundamental needs supporting harmonics.

Use **Select interval** or **Adjust A–B** to isolate a clean section if
there are gaps or irregular sample times. Select at least 16 samples.
A longer interval gives finer frequency spacing. See the
[analysis rules](charts.md#find-oscillations) for the timing checks.

## Save and reopen a layout

Choose **Workspace → Save as** to create a `.verlet.toml` file. To keep
the current time span, choose **Use … as default view** before saving.
Open the file with **+ → Open file…** or pass it as the
desktop argument. Select a session or recording, review the matches, then
choose **Apply in new tab**. Unresolved signals keep their places. Choose
**Rebind** to select compatible fields. In a live session, search by
path or enter an indexed field such as `motors[150].speed`. The search
includes fields you have never expanded. Saved watches and formula
inputs use the capability ID and selectors, so closing a branch has no
effect on what the workspace restores.

See [persistent workspaces](workspaces.md) for matching rules and examples.
See the [model view](model.md), the [chart controls](charts.md) and
[derived signals and transforms](derived-signals.md).

## Design and future work

The [capability tree](capability-tree.md) describes the model behind the
Browser and the work that remains. See
[hardware workspaces and the symbol browser](hardware-workspaces.md)
for offline setup, rebuild review and bulk selection. The following
layout also describes planned features such as a pointer editor.

## Window

One native window with a tab per offline workspace or live session. Each tab
retains its own search, selections, watches and time range. Switching tabs
keeps acquisition running. A tab name is a label. Use the runtime's
`SessionId` for live operations, even if two tabs have the same target name.

| Area | Interaction |
| --- | --- |
| Session bar | See session status, target, transport and warnings. Record or open **Board** and **Panels**. In narrow windows, **⋯** holds **Workspace**, **Share** and **Settings**. Active sharing stays visible. Errors and facts that do not fit take a second row. |
| Browser | Filter and search the live tree. Read, watch or plot the selected row in its details, or open a parameter in Tuning. The filter menu switches to the symbols of the ELF. **Address** opens the manual memory form. |
| Table | Watch live values and edit one field at a time. |
| Tuning | See the active value, draft, range, baseline and write result of one parameter. Write it, restore it or review several drafts. It stays open while you browse another signal. |
| Analysis | Stack lanes by unit. Show the actual clock, time range, shared cursor and gap markers. Hide a lane without stopping its watch. |
| Watches | See the trend, latest value and state. Hover over the signal name for type, binding and rate. Select it to open its details in the Browser. |

Use the system theme, tabular digits and monospaced addresses. Label traces by
name and unit. Show focus, gaps and connection state without relying on color.

**Keyboard.** Cmd/Ctrl+O opens a file. Cmd/Ctrl+F focuses the Browser
search. [Find a live signal](#find-a-live-signal) lists the tree keys.
Space freezes or resumes a focused plot and plots the selected Browser row. Text fields keep the native
editing shortcuts.

## Discovery and inspection

The Browser and Symbols answer different questions. The Browser shows what a
live session offers through `Session::discovery`. Symbols show what the selected
[ELF](elf.md) contains. An ELF entry never grants a live operation.

### Browser walkthrough

Use the [PI demo](#run-the-mock-window) to try the interaction before
connecting hardware. The plot stays visible throughout.

1. Select `motor.state.speed`. The details show its type, unit and controls.
   The demo already plots it, so the rate comes from the running watch.
   **Update watch** appears once you change it.
2. Search for `kp`. Both matches appear with their paths. The trial
   observation `state.trial_kp` can be watched. The setting `config.kp`
   offers **Edit in Tuning** for the whole `motor.config` record.
3. Choose **Edit in Tuning**. This reads the current gains. Change `kp` and
   check that `ki` stays visible. **Discard** drops the draft and leaves
   the gains alone. Repeat with **Write to target** and compare the next
   trial with the previous one.
4. Press Escape to leave the editor. In the tree, press it again to clear the search. The
   branches and scroll position from before the search return. The speed
   watch and its history are intact.

### Browser rules

- Derive capability actions from operation signatures and binding status.
  A readable configuration can be inspected without offering a watch.
  Show record fields and bounded array elements as selectors. Keep the
  parent capability ID intact.
- Search the ELF index on a blocking task. List qualified names, type, source
  location and address. Disambiguate equal names by definition. Expand
  members on demand and page large arrays. Rebuild the virtual tree from
  materialized rows with stable keys. Store expansion state outside the index.
- The memory inspector edits a typed read. Start with an address or selected
  definition, then allow a member path, signed byte offset, explicit pointer
  steps and final type. Show both the declared and interpreted type.
  Preview the initial address and RAM check without acquiring. **Read once**
  issues a fresh operation. A moving destination stays a pointer expression.
- Preserve explicit union choices and unverified builds in the inspector.
  A different ELF opens separately. Never retarget existing traces by name.
  Copy the exact ID, address or selection for CLI use.

## Table

Choose **Panels → Table** in a live tab.
Choose **Fill** to give Table the whole work area.
**Panels → Reset panels** restores the usual layout.
Turn on **Settings → Open live tabs in Table** to start new sessions there.
The usual layout remains the default.

Type a capability name or a symbol from the loaded ELF.
Press Enter to add the first match or click a suggestion.
A record or array adds its scalar fields.
Choose a smaller branch if it exceeds the watch limit.
New watches request 10 Hz.
Existing watches keep their rates.
Table and Watches show the same list.
Use the arrows to move a row.
Choose **×** to remove its watch.
Save the workspace to keep the rows and layout.

A dash means there is no current sample.
**Stale** marks an old value or a stopped watch.
Freezing a chart leaves Table live.
See [Edit in Table](parameter-tuning.md#edit-in-table) for checked writes.

## Watches and plots

One row owns one desktop reader. The table and all traces for that row use
the same observations. Adding a second field calls `Session::watch_with`
again. The core can share the parent acquisition when the binding and rate
match. Inspect the returned `Watch` for the actual route, acquisition and
clock. Keep automatic binding choice available and let the user pin a route.

Start the demo with `motor.state` selections `speed` and `current` on
`telemetry` at 100 Hz. Both use target time. Make the slower `mock` poll
route available for comparison. A binding or rate change starts a new trace
segment. Validate the replacement before dropping the working reader.
A failure leaves the old row running. Never silently retry another route.

- **Time.** Link lanes only within one session and clock domain. Keep host
  and target time in separate groups. Use source microseconds on the x-axis.
  A cursor reports the nearest actual sample and its time, with no value
  inside a gap. Zoom about the pointer and pan through retained history.
- **Precision.** Retain typed values and integer timestamps. Subtract local
  origins before converting coordinates to floats, including for large
  `u64` counters. Display exact values in the table and cursor. Use steps
  for booleans. Show non-finite floats as text and break the line.
- **History.** Start with a 10-second rolling window, at most 10,000 events
  per scalar row and 32 rows with history across the app, including stopped
  rows. Count at most one frozen copy per row. Treat these as initial
  desktop budgets. Keep first, minimum, maximum and last in time order per
  pixel column within each continuous run. Never join across a gap.
- **Freeze** holds a bounded snapshot of the visible plots and cursor.
  Watches and the table's **Latest** column continue. **Live** discards the
  snapshot. **Stop** drops the reader and retains its last history.
  Removing the row also releases that history. Neither detaches the target.
- **Failure.** Show missing count and reason for each gap. Drain retained
  events before displaying the terminal error. Keep failed rows visible.
  A disconnect ends the session's readers. [Reconnect](#after-a-lost-link) with a new
  session ID, fresh validation and a visible break in history.

## Native implementation

The [desktop crate](../crates/verlet-desktop/src/lib.rs) uses RXUI's
native application, split panes, virtual trees and lists. Keep window state in RXUI entities. Render a plot as one
`CustomElement` with retained drawing state. Prepare clipped paths using
RXUI's wgpu renderer first. Measure before introducing a custom GPU pipeline.
Use ordinary controls for axes, legends and accessible values.

Own one in-process [runtime](runtime.md) for the application. Keep
enumeration, indexing, attachment, one-shot reads and worker joins off the
UI thread. Tag completions with workspace generation and applicable session
ID. Discard stale results. If a cancelled attachment succeeds, detach it.
Closing a live tab requests detach. The lease can remain busy during teardown.
On exit, stop readers and join the runtime workers before quitting.

The core's default subscription history holds 64 entries. At 1 kHz that can
cover just 64 ms. A slow frame, hidden tab or window drag must not decide
how often the desktop consumes watches.

1. One desktop reader thread owns the active watches. Drain them fairly
   with `recv_timeout(Duration::ZERO)`, distinguishing timeouts from closed
   readers. Sleep between passes, initially up to 8 ms while active. Block
   on commands when idle. The core worker alone schedules acquisition.
2. Append typed events to bounded per-row histories. Publish changes in
   batches through RXUI's `ApplicationWakeHandle` and `Application::woken`.
   Coalesce pending notifications, not samples. Keep terminal status outside
   the history. Give each replacement a new buffer. The reader drops its watch when the row releases the old buffer.
3. Paint at most once per frame. Take short snapshots of changed data and
   release locks before geometry preparation. Reuse unchanged traces. An
   expired display window differs from an acquisition gap. Preserve explicit
   core overrun events. Recording needs an independent reader.

## Adding memory signals while attached

The desktop calls [`Runtime::add_probe_signal`](runtime.md) for additional
signals and refreshes every tab on that session. Catalog order stays stable.
The desktop requires a distinct ID for a new path. Select an existing signal
in the browser to restart a removed watch. Only disconnecting releases the
whole catalog and the probe.

## Delivery and checks

1. **Mock window (implemented).** The [desktop tests](../crates/verlet-desktop/src/tests.rs)
   check shared acquisition, independent readers, failed edits, freeze and
   resume, disconnect and exact counters. The [reader tests](../crates/verlet-desktop/src/reader.rs)
   cover gaps and UI stalls. Measure latency, missed samples and memory under
   load before settling on the polling interval and history limits.
2. [Probe tests](../crates/verlet-desktop/src/hardware/tests.rs) check
   the ARM fixture, typed preflight, cancellation, a second watch on a
   running fake probe, recording and replay. The native controls test
   requires a GPU and system fonts.
3. To exercise the desktop session without a window on the
   [H723 bench](../crates/verlet-firmware/examples/h723/README.md), set
   `VERLET_H723_ELF` to the flashed image and `VERLET_H723_PROBE` to the
   exact probe selector. Run
   `cargo test -p verlet-desktop h723_desktop_session -- --ignored --nocapture`.
   This test opens a real MEM-AP connection. It never flashes the board.

The [docking tests](../crates/verlet-desktop/src/docking.rs) exercise panel
grouping, splitting, resizing and workspace storage. Charts stay inside
Analysis. Each row holds one or two charts.
