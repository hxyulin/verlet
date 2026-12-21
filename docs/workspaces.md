# Persistent workspaces

The desktop supports [in-memory chart layouts](desktop.md#arrange-charts)
in live mock sessions and [recordings](recording.md). Workspace files and
the save and restore workflow below are proposed.

A workspace answers “what should I see when I tune this controller again?”
Save the signal requests, formulas and [chart layout](charts.md) once.
Apply them to a later run without rebuilding the dashboard. Keep samples in
MCAP. A workspace remains useful when the original device is unplugged.

## First use

1. Open a demo or a recording. The current tab starts as an untitled
   workspace. No project setup is required.
2. Plot speed, overlay a rolling mean and put the residual in a second
   chart. Choose **Save workspace** and name it `motor.verlet.toml`.
3. Open a recording of the same motor. **Apply workspace** previews the
   matches, missing fields and changed units. Confirm to open the layout
   in a new tab. The original tab and its recorder continue.
4. Next week, open the workspace directly. Choose a live session or a file
   for its source. See which signals resolve before starting any watches.

## What the file owns

Use one versioned UTF-8 TOML document per dashboard. The editor and file
describe the same model. See the [complete example](examples/motor.verlet.toml).
The example uses the existing demo fields. It asks for two source signals
and draws four traces across two charts.

| Object | Saved meaning |
| --- | --- |
| Source | A named place to bind a live session or recording. Optional target hint and optional relative recording path. |
| Signal | Source, capability ID, ordered field/index selectors, expected type and unit, clock, rate and automatic or pinned binding. |
| Derived signal | Stable name, expression and explicit alignment settings when required. No acquisition of its own. |
| Time group | A named shared horizontal viewport, initial span and optional link preferences. |
| Chart | Stable ID, title, time group, relative height, axes, ordered traces and pinned measurements. Array order determines vertical order. |
| Trace | One placement of a signal. Label, axis, color, line style and initial visibility belong to the placement. |

Use identifiers as references. Renaming a label has no effect on formulas.
Renaming an identifier updates every reference in one undoable edit. Use
typed IDs internally. Reject duplicate IDs, dangling references, cycles,
nonpositive spans, invalid bounds and unknown options with a file location.
Use a single namespace for raw and derived signals.

A source may refer to many signals. One signal can feed several traces,
calculations and table cells. Each chart owns its scales. Two charts can
show the same signal at different scales. A chart can be duplicated,
reordered, resized or maximized without restarting a watch. Start with a
vertical stack. Defer free docking and arbitrary grids.

## Binding a workspace

A tab owns the saved document and its current bindings. Multiple tabs may
use the same managed session. Keep acquisition ownership with the runtime.
A layout change never detaches a session. If other tabs or a recorder
still use it, closing one tab releases only that tab's readers. An explicit
disconnect names the session and lists affected consumers first.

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
- **Firmware.** Save the original symbol or manual memory declaration,
  interpretation, member path, pointer steps and artifact identity when
  these become available on desktop. A changed build requires a new
  resolution and review. A cached address or matching display path cannot
  establish identity.
- **Partial matches.** Retain unresolved traces in place with a reason and
  **Rebind**. Block only the formulas that depend on them. Show compatible
  plots normally. Never substitute zero, change units or select a device by
  discovery order. Unsupported versions leave the open document untouched.

Opening a document never attaches a probe, starts a recording, writes a
parameter, invokes a procedure or runs a script. Opening a relative recording
requires an explicit file choice if it escapes the workspace directory.
Resolve each path relative to the document. Offer **Locate file** for a moved
recording. Treat an unexpected file identity as a different run.

## Saving and recovery

**Save** updates the named document. **Save as** creates a copy. Write to a
temporary sibling, flush and replace atomically. Preserve the previous file
on failure. Detect external edits before replacing it. Prompt to reload or
save a copy. Keep a newer document version read-only until supported.
Preserve comments and unrecognized extension sections when editing by hand.

Store window geometry, recent paths, pane sizes, transient zoom, search,
selection and crash recovery locally. Moving a cursor or following incoming
data never dirties a document. Persist view defaults only on an explicit
**Use as default view** action. Keep the raw history, frozen snapshots,
runtime IDs, tree indices, open handles and credentials out of the file.
Save named annotations and loop ranges only against a specific recording
identity and clock. Do not carry them into another run by default.

## Implementation order

1. Introduce a common chart model for live and replay tabs. Keep the
   [live readers](../crates/verlet-desktop/src/model.rs) and
   [recorded streams](../crates/verlet-desktop/src/media.rs) as separate
   data sources. Resolve a stable signal ID to a descriptor, clock, segment
   and typed history window. A chart never acquires a reader directly.
2. Add ordered charts, shared scales, overlay placement, tab-local edits
   and undo. Prove that moving or copying traces keeps the same watch cursor.
3. Add TOML loading, validation, save, restore and rebinding. Implement the
   raw subset first. Reject later expression and measurement fields with
   a diagnostic until enabled. Wire the same validator to the editor.
4. Add [cursors and analysis](charts.md#measure-an-interval), derived signals
   and pinned measurements. Keep comparison across runs as a separate step.

Test saving, closing and reopening through both sources. Reorder record
fields, remove one, change a unit, duplicate a stream and move a recording.
Verify that unaffected charts still resolve and every unresolved reference
can be repaired. Simulate a failed save and a late load completing after a
different file has opened. Verify the previous file and active tab survive.
