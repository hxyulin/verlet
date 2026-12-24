# Hardware workspaces and the symbol browser

## Open a bench

1. [Connect a board](desktop.md#connect-a-board), add signals and arrange
   charts. Choose **Workspace → Save as**. Save beside the firmware build
   directory to keep the ELF path portable.
2. Open the saved TOML. The offline tab lists requests, chart traces and
   formulas while a background task resolves each field. Opening the file
   never scans USB, attaches a probe or starts acquisition.
3. Use **Locate ELF** for a missing image or **Replace ELF** for a rebuild.
   Review changed definitions. **Edit** changes the session signal ID, poll
   rate or a manual address. **Skip** leaves a row unresolved for this run.
4. Choose **Connect** and pick a probe, or choose **Reuse** on a listed
   session for this chip. Check the mode and clock. **Connect 5 of 7**
   starts five watches including any hidden inputs. Missing traces keep
   their places. The session bar reports the actual SWD clock separately.
5. **Workspace → Rebind** on a saved live tab opens a separate offline
   review. Existing readers keep running. **Reconnect** on a disconnected
   saved tab opens the probe directly while the ELF is unchanged. It uses
   this review after a rebuild or for manual addresses. Closing one shared tab leaves the other
   readers running. See [session ownership](workspaces.md#binding-a-workspace).

A matching local file verifies the host artifact. An ELF with an
[SDK identity block](firmware-identity.md) also requires a live build
match before connection. **No build ID** means you need to check that
the ELF is the one you flashed. To use recorded data
instead, choose **Workspace → Use recording** from the offline tab.

Try the [two-motor example](examples/gimbal.verlet.toml) offline. Choose
**Locate ELF** and select the [ARM fixture](../crates/verlet-core/tests/fixtures/elf/app.elf).
The fixture illustrates the layout. Only connect to firmware built from
the matching image.

```sh
cargo run -p verlet-desktop -- docs/examples/gimbal.verlet.toml
```

## What survives a save

Use version 4 when a workspace contains hardware declarations. Keep writing
the oldest sufficient version for other documents. A v1–3 capability alone
cannot reconstruct a memory read. Let users bind it to a live session or
choose a field explicitly and save the resulting declaration.

Store a typed declaration for each hardware request from the moment it is
chosen. Derive the validated core memory plan and recording metadata from
that declaration. Keep JSON serialization at the recording boundary.

TOML excerpt using the [ARM fixture](../crates/verlet-core/tests/fixtures/elf/app.elf).
The user supplied the unit. Charts and time groups are omitted.

```toml
version = 4
name = "Gimbal"

[sources.board.hardware]
chip = "STM32H723VG"
speed_khz = 4000

[sources.board.hardware.images.app]
path = "build/app.elf"

[signals.right_current]
source = "board"
capability = "motor.right.current"
select = []
type = "f32"
unit = "A"
clock = "host"
rate_hz = 100

[signals.right_current.memory]
kind = "elf"
image = "app"
symbol_id = "be280075762028682af9fbd052181771ce4feaabe91a7fffc9f85a40708b8bee-d3a"
qualified = "app::control::GIMBAL"
linkage_hex = "5f524e764e7443733234444f3242587671716c5f3361707037636f6e74726f6c3647494d42414c"
member = [{ field = "motors" }, { index = 1 }, { field = "current" }]
declared_type = "f32"
previous_address = 0x2400000c
```

- The workspace key `right_current` holds chart placements, pins and formula
  references together. The capability ID identifies the session operation.
  Assign it once on creation. Changing a label, filter or ELF keeps both keys.
- `member` traverses the physical layout, including wrappers and explicit
  union arms. `select` selects within the exposed capability value. A scalar
  memory signal has an empty `select`. Keep the declared type and any union
  steps, enum tag mappings and guard conditions needed to detect interpretation changes.
- Each image key groups requests for **Locate ELF**. Its optional path follows
  the [relative path rules](workspaces.md#saving-and-recovery) for recordings.
  Each row's symbol ID embeds the SHA-256 of its last accepted ELF. Partial
  review can therefore advance one row without accepting a new build for
  its siblings. Preserve unresolved declarations across Save and Save as.
- Manual reads use `memory = { kind = "address", address = 0x2400000c }`
  and the signal's exact type. Reject mixed variants. A previous ELF address
  is only for the diff. Never fall back to reading it.
- Omit `speed_khz` for Auto. Default to MEM-AP on every new connection.
  Debug requires a fresh choice and halt warning. Keep serial numbers,
  session IDs, reported speeds and attachment consent out of shared files.
  The desktop keeps the last probe of a layout in its local settings. It
  only preselects that exact probe and never connects by itself.
- Replay binds to recorded streams and needs neither ELF nor USB. Preserve
  existing declarations when editing a layout on replay. Never infer a live
  declaration from capture metadata alone.

## Review a rebuild

Resolve the named root and physical steps with the [ELF index](elf.md#from-a-definition-to-a-signal).
Check the resolved scalar, alignment, extent and chip RAM map offline.
Review the address changes and affected formulas before accepting a build.
A host file change and a board identity mismatch are separate states.

| Evidence | Action |
| --- | --- |
| Same file, saved ID, definition, member and interpretation agree | Ready. Recompute the address even here. A conflicting declaration needs review. |
| New file, unique exact qualified name, same steps and interpretation | Offer **Accept compatible** for this group. Include unchanged addresses. Show the diff before acceptance. |
| Duplicate or conflicting definitions, changed layout interpretation, union selection or enum mapping | Inspect candidates and choose explicitly. Never select the first readable definition. |
| Missing field, unsupported read or failed RAM check | Keep unresolved. Offer **Rebind** to another compatible leaf. |
| Manual address | Confirm the address and type in the connection preview each time. No symbol can establish that the bytes still mean the same thing. |
| Future independently confirmed firmware mismatch | Block affected ELF reads. Keep unrelated sources available. |

A symbol ID is valid only within its own file. Across builds use exact
qualified names. Raw linkage bytes, when available, can corroborate a match
or narrow the candidate list. A changed Rust hash alone need not block a
unique qualified match. Conflicting evidence requires individual review.
Short labels, suffix matches, source lines and old addresses are search aids.

**Rebind** keeps the workspace key and checks type, unit, clock and dependent
formulas. A type change requires an explicit edit and revalidation. Never
insert a cast. Mark accepted edits dirty. Only **Save** changes the file.
Keep dependent traces unavailable while an input is missing.

## Apply a selection

Offline edits need no session. Before live apply, validate the entire chosen
set against the [workspace limits](workspaces.md#shared-layout-fields), the
app-wide watch budget, RAM layout and capability namespace. Show which rows
exceed a limit. Never trim the selection silently.

For a new connection, pass one layout with all selected signals to the
runtime. For a shared session, check the actual chip, attachment and speed
with the user. Reuse an existing ID only for an identical read plan and
compatible descriptor. On conflict offer a different ID or a deliberate
reconnect. Append all new declarations in one validated catalog update.
Keep existing readers and the recorder's stream list intact.

Stage readers before publishing the tab change. On failure release staged
readers and close any newly acquired, unused session. An already published
append to a shared catalog remains available for retry. Ignore stale task
completions. Use the existing scheduler for polling and batched RAM reads.

## Symbol browser

Open an ELF at startup or in **Connect**. On a live probe tab,
**Symbols from ELF…** in the filter menu of the Browser switches the left pane from the session's capabilities to the ELF. **Raw address…**
opens the manual reader. Browsing an ELF never reads device memory.
Tabs sharing one probe keep their own ELF. Check the file name and the
first eight digits of its SHA-256 above the search box. Hover for the path.

- **Roots** filters static definitions as you type. Expand a record, union
  or array to see its immediate children. Roots and children appear in
  pages of 64. On a large array enter the zero-based index and press Enter
  to start a page there.
- **Fields** or Enter in the search box runs a separate member search.
  It matches compact paths, physical paths, linkage, demangled names and
  enum alternatives without regard to case. **Branch** restricts the search
  to the focused root. Use **Roots** to return to tree navigation.
- Member search skips arrays longer than 64 elements. If a search exceeds
  its [discovery budget](elf.md#compact-member-names), the previous list
  stays available. Narrow the search to a root or expand it by hand.
- Hover for the full path, source, type and address. An unavailable field
  shows the reason. Read an enum's stored tag with `@tag`. For a guarded
  payload the tooltip shows [single word or best effort](elf.md#guarded-reads).
  Select it to watch or plot. RAM edits stay disabled. A changed tag address,
  type or condition requires review. Selecting a union arm chooses an interpretation.
- Click a readable field or press Space to check it. Shift-click or
  Shift-Space extends the selection across visible readable fields. Arrow
  keys move the focus and expand or collapse branches. Enter on a tree row
  inspects it. Expanding a record selects none of its children.

Checks follow the exact image, root and physical selectors through filters.
Changing the ELF clears them. **Rebind** accepts one leaf. On a live tab,
choose **Watch** or **Plot** directly. Use **Options…** to clear individual
checks or the whole list, edit IDs and units, or choose a chart.
A blank rate inherits **Default Hz** (50
initially). The desktop accepts up to 32 watches across live tabs.

**Watch** adds rows without plots. **Plot** adds traces to the selected
chart or creates charts grouped by known unit. Each unknown unit gets its
own new chart. On an existing chart the normal clock and axis rules apply.
A repeated selection can place an existing reader on another chart.
After adding fields on a live tab, the browser clears the checks and
keeps the search and expanded branches. An existing ID keeps its unit.
Choose a different ID to give the same field another unit label.
Undo removes the placements from one batch together. It keeps the watches.
An ongoing capture retains its original stream list.

In the [paged fixture](../crates/verlet-core/tests/fixtures/elf/paged/paged.elf),
try the array browser. Expanding `history` and jumping to 4999 reaches its final element.
A whole-file search for all fields exceeds the result budget. Selecting
`heartbeat` and searching **Branch** returns just that field.

Pointer chains and explicit reinterpretation remain CLI features.
