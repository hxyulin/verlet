# Persistent workspaces

A workspace saves raw requests, formulas and [chart layouts](desktop.md#arrange-charts)
as UTF-8 TOML. A live tab and a recording can use the same dashboard.
Samples stay in [MCAP](recording.md).

## First use

1. Open a demo or a recording. Add current to the speed chart with **+ Trace**.
2. Choose **Workspace → Save as** and enter `motor.verlet.toml`. Save before
   closing the tab. The desktop does not autosave or prompt on close.
3. Select a live tab or a recording and choose **Open**.
   Choose that source or locate a different recording. Review the matches.
4. Choose **Apply in new tab**. Compatible signals appear immediately.
   Unavailable signals keep their places with a reason and **Rebind**.
   To skip a match, choose **Rebind → Leave unresolved**.

You can also launch the desktop with the [sample workspace](examples/motor.verlet.toml).
Choose **New demo session** to try it without hardware.

```sh
cargo run -p verlet-desktop --features mock -- docs/examples/motor.verlet.toml
```

## Shared layout fields

[Docking](desktop.md#arrange-panels) uses optional
`extensions.verlet_live_dock_v1` and `extensions.verlet_replay_dock_v1` tables.
They store the panel order, selected tab in each group, browser visibility
and split positions in logical pixels or fractions. The default layout
needs no table. Changing panels does not change the workspace version.
The desktop rebuilds each layout from panel names on open. A malformed
layout, a duplicate or missing panel, or an invalid divider position
restores the default for that mode. A layout without Tuning gains it as a
tab beside the Browser. Saving replaces that mode’s layout.

Use one source and one initial time span per tab. The file accepts at most
2 MiB, 64 raw signal requests, 32 charts, 64 placements and 32 visible
signals. Live watches also count against the app-wide 32-row limit.

| Entry | Saved fields |
| --- | --- |
| `sources` | Optional target hint, relative recording path and recording start time in nanoseconds. |
| `signals` | Source name, capability ID, ordered field or index selectors, scalar type, optional unit, clock, rate in Hz and optional binding. |
| `time_groups` | Default span in microseconds from 100,000 through 10,000,000. Host and target clocks stay separate. |
| `charts` | ID, title, time group, height from 1 to 4, left and optional right axes with automatic ranges, and ordered traces. |
| `traces` | Signal name, optional label, left or right axis, [color](#trace-colors) and initial visibility. |
| `measurements` | Optional chart entries with a trace's signal name and the unique metrics pinned to that trace. |
| `extensions` | Optional application-specific TOML data. The desktop reads its panel layouts here and preserves other entries. |

The desktop stores paired charts and divider positions under
`extensions.verlet_chart_rows_v1`, keyed by chart ID. A right-hand chart
names its left neighbour in `beside`. The left chart's width share and
the row height use thousandths (`share` and `weight`). Without this
extension, each chart occupies its own row at its saved `height`.

A missing binding means automatic selection. Live saves include watch-table
rows even when hidden, stopped or absent from all charts. Review them before
applying, since matched rows start fresh watches. Transient solo, maximize,
zoom, cursor, selection, analysis settings and results, frozen history,
session IDs and open handles stay out of the file. Choose **Use … as default
view** before saving to change the initial span.

Each chart can pin `min`, `max`, `mean`, `peak_to_peak`, `rms`, `std_dev`,
`midrange` and `count`. For example, place this line inside a chart that
contains `speed`.

```toml
measurements = [{ signal = "speed", metrics = ["min", "max", "mean"] }]
```

The parser rejects unsupported versions, duplicate IDs, dangling references,
incompatible units, mixed clocks on a chart, invalid colors and unknown fields.

### Trace colors

A trace color is a palette name or a fixed color.

| Form | Example | Drawn as |
| --- | --- | --- |
| Palette name | `blue`, `teal`, `amber`, `purple`, `pink` | The theme's shade, lighter on dark backgrounds. |
| Hex | `#f80`, `#ff8800` | The same sRGB color in every appearance. |
| `rgb()` | `rgb(255, 136, 0)`, `rgb(100% 53% 0%)` | As hex. Each channel is 0 to 255 or 0% to 100%. |
| `hsl()` | `hsl(32, 100%, 50%)`, `hsl(32deg 100% 50%)` | As hex. Hue is in degrees and wraps at 360. |

Names and functions ignore case. Commas and spaces both separate values.
The parser rejects alpha values, such as `#ff880080` or `rgba(…)`, and CSS
names outside the palette. Saving writes a palette name or lowercase
`#rrggbb`, so `hsl(32, 100%, 50%)` becomes `#ff8800`.

```toml
traces = [{ signal = "speed", axis = "left", color = "#ff8800" }]
```

In the desktop, open a trace's name menu to choose a palette swatch or type
any of these forms. The field previews the color, names what is wrong with
rejected text and warns when the color has under 3:1 contrast with the
current background. Fixed colors keep the workspace version. Builds without
this feature reject them.

## Binding a workspace

A tab owns the saved document and its current bindings. Multiple tabs may
use the same managed session. Keep acquisition ownership with the runtime.
A layout change never detaches a session. If other tabs or a recorder
still use it, closing one tab releases only that tab's readers. Disconnecting a shared session lists affected tabs first. Stop any active capture before disconnecting.

- **Live.** A target name is a hint. Choose a concrete session, resolve the
  Subscribe operation, validate the selector and check rate, binding, type,
  unit and clock. An omitted binding means automatic. A pinned binding must
  resolve exactly. Show the actual route separately. A workspace cannot
  confer access to a field that the provider omitted.
- **Recording.** Match the capability and full selection, including the
  recorded selection prefix. A recorded parent can supply a child. An
  isolated child cannot reconstruct a parent. Prefer a single exact matching
  stream, then a unique compatible parent. Surface duplicate candidates,
  changed rates and route differences for explicit selection. Never
  synthesize samples to meet the live request.
- **Firmware.** Versions 1–3 need an existing source with matching capabilities.
  The [version 4 format](hardware-workspaces.md#what-survives-a-save)
  adds ELF and manual memory declarations for offline setup. A changed
  build requires fresh resolution and review. A cached address or matching
  display path cannot establish identity.
- **Partial matches.** Retain unresolved traces in place with a reason and
  **Rebind**. Show compatible plots normally. Never substitute zero, change units or select a device by
  discovery order. Unsupported versions leave the open document untouched.

Opening a document never attaches a probe, starts a recording, writes a
parameter, invokes a procedure or runs a script. Opening a relative recording
requires an explicit file choice if it escapes the workspace directory.
Resolve each path relative to the document. Offer **Locate recording** for a moved
recording. Treat an unexpected file identity as a different run.

## Saving and recovery

**Save** updates the named document. **Save as** requires a new path.
The desktop writes a temporary sibling, syncs it and replaces the destination
atomically. Before replacement it compares the file with the text it opened.
If another editor changed it, choose **Reload** to review the disk version
or **Save as** to keep a separate copy. The writer normalizes TOML formatting
and collects comments at the top in source order.

A recording inside the workspace directory can be offered by relative path.
Absolute paths, parent traversal and symlinks that leave the directory
require **Locate recording**. A different recording start time triggers a
new-run warning. The timestamp alone cannot establish file identity.

## Version 1

Raw-only layouts without hardware declarations use version 1. The desktop reads existing files and
keeps writing version 1 until the tab contains a formula.

## Version 2

The [analysis workspace](examples/analysis.verlet.toml) overlays a moving
mean and pins four measurements on a separate residual chart. Try it with

```sh
cargo run -p verlet-desktop --features mock -- docs/examples/analysis.verlet.toml
```

```toml
[derived.smooth]
expression = "moving_mean(speed, 100ms)"

[derived.ripple]
expression = "speed - smooth"
```

The `signals` and `derived` tables share one namespace. Use a key from
either table in a trace or measurement. The desktop saves up to 32 named
[formulas](derived-signals.md#supported-expressions), including unused
definitions and raw inputs that have no trace. It infers result types,
units and clocks from the saved requests. A legend label only affects
one placement.

Definitions can refer to later entries. The reader checks all expressions,
references, units and axes before starting watches. A formula can use
several results that share one raw timeline. Cycles fail validation.
Missing fields keep their places. Use **Rebind** on the raw request to
repair all dependent results.

## Version 3

The [tracking workspace](examples/tracking.verlet.toml) samples two signals
at different rates. The result uses measurement timestamps and can hold
each command for up to 15 ms. Only the results need traces.

```toml
[derived.error]
expression = "command - measured"
driver = "measured"

[derived.error.align.command]
mode = "previous"
max_age_us = 15000
```

A formula that combines timelines needs a driver. Omit the alignment
entry for exact matching. A downstream formula such as `abs(error)`
inherits the timeline and match decisions. A layout without hardware uses version 3
while any definition needs alignment, even if it has no placement.
Removing the last such definition restores the oldest compatible format.
See [matching rules](multi-input-formulas.md#decide-a-match) and
[validation](multi-input-formulas.md#workspace-version-3).

## Version 4

[Hardware workspaces](hardware-workspaces.md) add chip and ELF hints to
the source and a typed memory declaration to each hardware request.
Reopen the file to review the saved reads offline, connect a new probe,
reuse a session or apply the layout to a recording. Formula and chart
references survive a change of signal ID.

## Later phases

Keep geometry, recent paths, pane sizes and crash recovery local. Save
annotations and loop ranges only against an identified run and clock.
Keep comparison across runs as a separate step.
