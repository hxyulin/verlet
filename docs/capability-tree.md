# Shared capability tree

The shared index powers the CLI text tree and the desktop's live signal
browser. The [unified Browser](#desktop-browser) below is the next design
step. Today the desktop still has separate Signals, Parameters and Session
views. The [PI controller walkthrough](desktop.md#proposed-browser-walkthrough)
describes the proposed interaction.

The tree is a view. The [typed catalog](capabilities.md) and the
[session map](session-map.md) stay the sources of truth. The tree adds no
registry and requires no daemon protocol or firmware change. The CLI,
session MCP, desktop and eventually web can all use it.

## Starting point

Before the shared index, Verlet at `775d317` arranged the same information
several ways.

| Client | Behavior before the change | Gap |
| --- | --- | --- |
| CLI | `write_tree` in [output.rs](../crates/verlet-cli/src/output.rs) groups capabilities by path and sorts names. It prints every ID that shares a path. `--map` prints actions as a second list. | Shows one "primary" type per capability. Fields are not listed. |
| Session MCP | `session_list_signals` pages 32 rows and matches part of an ID or path. | A flat list. Actions come from `session_status`. |
| Desktop Signals | `discover` in [model.rs](../crates/verlet-desktop/src/model.rs) expands the subscribe or read schema up front. A row is an index into that list. | A procedure with only Invoke is absent. |
| Desktop control | `desktop_list_signals` returns a display path and an optional chart key. `desktop_watch` takes the path. | A path that two entries share cannot name one of them. |
| Desktop Parameters and Session map | `parameters::discover` filters the catalog again. [actions.rs](../crates/verlet-desktop/src/actions.rs) maps session actions to seven fixed rows. | Three Browser modes over one session, each with its own row model. |

This arrangement exposed three problems.

- **Collisions.** A node is found by parent and name. Two scalar
  capabilities with one display path share a node and the second replaces
  the first. A capability at `motor.state.speed` declared after the record
  `motor.state` replaces the `speed` field. Declared before it, both rows
  exist with identical labels.
- **Size.** An array creates one node per element up to its maximum
  length. Search lowercases every path and rebuilds the whole tree on each
  keystroke.
- **Reads on navigation.** Expanding a parameter row requests a read.
  Opening **Parameters** with one unexpanded row requests one too.

Saved workspaces already store `capability`, `select` and `binding`. The
CLI and MCP already address a field as an ID with a selection. The session
map already lists actions without touching the target. The proposal keeps
all three.

## Identity

Scope references to one session. A group supports navigation only. Values
and session actions have separate identities even when their labels match.

```rust
pub enum NodeRef {
    Group(String),  // catalog path, only for display state
    SessionGroup,
    Value { capability: CapabilityId, select: Vec<Selector> },
    Action(ActionKey),
}

pub enum ActionKey {
    RttUp { channel: Option<u32> },
    Serial,
    TaskTrace,
    Probe,
    Link,
    Firmware,
}
```

An empty selection names the whole capability. A field keeps the same
`CapabilityId` and adds typed field or index steps. For example, the field
`speed` of `motor.state` and a separate capability `motor.state.speed`
can display the same path. Keep both. Copying a CLI reference gives
`motor.state --select speed` for the first and `motor.state.speed` for the
second. Never parse a shortened display label to make a request.

An action key identifies a control across status updates. Its payload is
the existing `SessionAction`. Only that payload supplies readiness, effects
and sharing. Use `SessionAction::name()` at text boundaries. An RTT key
with no channel identifies the channel picker. Known channels can appear
below it. Before the first read, let the user enter an index without
scanning target RAM.

## Model

[`verlet_core::tree`](../crates/verlet-core/src/tree.rs) owns the index.
The following types borrow the metadata needed to draw a row.

```rust
pub enum Content<'a> {
    Group,
    Value { capability: &'a Capability, operations: Vec<OperationView<'a>> },
    Action(&'a SessionAction),
}

pub struct OperationView<'a> {
    pub signature: &'a Signature,
    pub selected: Option<&'a Descriptor>,
    pub bindings: Vec<&'a Binding>,
}

pub struct Node<'a> {
    pub at: NodeRef,
    pub name: Cow<'a, str>,
    pub content: Content<'a>,
    pub expandable: bool,
}
```

- Build a path index from the catalog iterator in `SessionMap`. Each path
  has ordered child segments and **a list** of capability IDs. A catalog
  without a session supplies an empty action list.
- Index declarations by ID too. Resolve a field directly from its ID and
  selection, even if a client has never expanded the parent. Reject an
  unknown ID or invalid selection instead of falling back to a path.
- Keep the index as owned data. Borrow the corresponding catalog and
  current actions when answering `node(reference)`, `children(parent, range)`
  or `search(query, range)`. The root has no parent. The desktop can keep
  the index beside the handle without borrowing from itself.
- Return references, labels and metadata only. Clients supply expansion,
  selection, access controls, current readings and any background work.
  Replacing cached actions never rebuilds the catalog index.

### Collisions

Group shared path prefixes. If a path has exactly one declaration, its
value row can also host declared descendants. A scalar can therefore
have an expansion arrow. If several declarations share a prefix with
children, keep a separate group for those children alongside the
declarations. Never pick one declaration to own the others' descendants.

List schema children first, then declared descendants. Merge field steps
across operations of the same capability. Never merge them with path
segments from another capability. When siblings have the same label, show
the parent capability ID on the field and the declared ID on the other
row. Use the full reference in accessibility labels. A catalog group named
Session stays distinct from the built-in session group.

Keep declaration order in the Browser and schema order within records.
The CLI sorts sibling path segments as it does today. Neither order is a
persistent key.

### Multiple bindings

Show each binding under its operation in details. Identify it by
capability, operation and `BindingId`. Keep catalog coverage separate from
whether a specific request can run.

- `capabilities --check` checks for any available binding per declared
  operation. An unbound declaration remains visible as `unbound`.
- For **Watch** and **Plot**, call `WatchOptions::resolve` with the chosen
  binding, clock and rate. A route at 100 Hz cannot satisfy a 1 kHz
  request. Show the resolver's reason.
- For read, write and invoke, follow the session's selected route, currently
  the first binding for that operation. A later available binding cannot
  enable a request that the session would reject.
- No client switches routes during a capture or retries a write or
  invocation automatically.

### Operation schemas

Keep the full `Signature` per operation. For each selector path, use
`Descriptor::select` on the read and subscribe outputs and the write input.
Only include operations where that path exists. A procedure shows both
its input and result in details. Its arguments and results do not create
watchable fields.

When types or units differ, show them separately in details. Never label a
read result with the subscription type. Use the subscription schema for
plots and the write descriptor for input limits. A field in a write schema
opens the whole record editor. Reuse the existing
[edit eligibility checks](parameter-tuning.md#what-can-be-edited), including
compatible reads and writes, supported field types and a fresh baseline.

### Refresh

A handle keeps its discovery snapshot. Reopen it to pick up added
capabilities. Rebuild the index once for the new snapshot. Keep selection
and expansion by reference. If a selection disappears, focus the nearest
surviving ancestor. A new ID at the old path is a different value.

The desktop currently uses `SignalId::Raw(index)` in charts, formulas and
recordings. Assign a stable slot per signal reference within each tab.
Keep visible row order separate from those slots. Never recycle a slot
while the tab has a watch, history, formula or pending request that uses
it. A collapsed branch can still have an active chart.

On schema change, keep captured data with its original descriptor.
Revalidate the selection, type, units and clock before reuse. A missing or
incompatible field stays unavailable with its history intact. Invalidate
stale edit baselines. A late reply belongs to the session, reference and
request that started it, even if the user has moved to another row.

### Lazy expansion and search

- Build only groups and declarations. Expand one schema level at a time.
  Page arrays in blocks of 64 with **Show more**. For variable lengths,
  the declared maximum is a bound. An index may be absent at sample time.
- Split the query on spaces. Each term must match the ID or display path,
  ignoring case. Walk record schema fields even under collapsed branches.
  Visit an array's element schema once. For `motors.speed`, show the
  matching array with a field hint. For `motors[3].speed`, validate the
  index and reveal that exact field. Never manufacture every index to find
  a match.
- Page results in stable order, with a continuation when more exist.
  The desktop shows up to 200 hits at first. **Show more** extends that
  window. A new query rebuilds the results synchronously from metadata.
  Keep the existing session MCP listing at
  32 declarations within 64 KiB. A field search must not silently change
  what one MCP row or offset means.
- Restore watches and workspace sources by ID and selectors without
  opening branches. Searching and collapsing must leave these working.

### No device reads on navigation

Building, expanding, searching, filtering and selecting in the signal tree
use only catalog metadata and cached session facts. These actions never
call a provider, acquire a subscription or move a cursor. The unified
Browser will extend this rule to Parameters. The current parameter editor
still reads its baseline on expansion. Display a value
only if the client already has a compatible observation. Mark stale data
after disconnect.

| Explicit control | Effect |
| --- | --- |
| Read once, Refresh | Read a value. A parameter refresh reads the complete record. |
| Edit | Open an existing draft, or read the complete baseline and open a new draft. Indicate the read before activation. |
| Watch, Plot | Start or share an acquisition. Plot reuses an existing watch with the same settings. |
| Apply | Run one checked write of the whole value, including the existing conflict and verification checks. |
| Invoke | Send the reviewed arguments once. |
| Start | Start this console or task reader. Show the effects from the session map. |

A raw serial session already receives bytes from attachment time. Starting
a viewer reads retained history. Starting an RTT reader can advance a
target read offset. Opening either panel leaves the reader stopped.

## Desktop Browser

Keep one dockable Browser and the existing dark theme. The default view
shows capabilities and a Session branch for the actions this connection
offers. With a console-only attachment, expand Session and focus Console.
No empty Signals branch is needed. **Symbols** stays separate because an
ELF entry grants no live operation.

The following example shows a probe session with two different values
named `speed`. Only the duplicate names need a qualifier.

```text
Browser                         All ▾
[ Search                            ]
▾ motor
  ▾ state                  MotorState
    ● speed · motor.state   12.4 rad/s
      speed · raw.speed           u16
      current                   f32 A
  ▾ config                MotorConfig
      kp                        0.80
      ki                        0.10
    home                    Procedure
▾ Session
    RTT                     unchecked
    Probe                    4000 kHz
─────────────────────────────────────
motor.config › kp          f32  0–100
Read once                 Edit record
```

**Rows.** Keep the 24 px height. Use a chevron for expansion and a dot for
an active watch. Show a cached value or type on the right. Put binding,
rate, bounds and operation names in details. A short status word replaces
the type when it explains why the selected action cannot run. Expose full
names, state and disabled reasons to assistive technology. Retain visible
keyboard focus and test contrast in both themes.

**Search and filter.** Cmd/Ctrl+F selects the search text. Down moves to
the first match. Show matches with their ancestors. Keep the filter in
one menu beside the Browser title.

- **All** includes procedures, read-only and unavailable entries.
- **Signals** includes readable or subscribable values.
- **Parameters** includes write operations and the parameter role.
- **Session** shows console, task and diagnostic actions.

A value can match several filters. It keeps the same identity, draft and
watch. Preserve pre-search expansion and scroll position. When a filter
hides the selected row, keep its draft, hide its controls and move focus
to a visible match. Restore the old selection on clear unless the user
chose another row.

**Details.** Use the lower part of the Browser for one selected row.
Show its exact ID and selectors with a copy action. Show compatible
controls first. Put routes, other operations, full symbol names and
disabled reasons behind disclosure. Keep the plot visible when the
user edits a gain. See the [PI walkthrough](desktop.md#proposed-browser-walkthrough).

**Keyboard.** RXUI uses printable characters for type-ahead. Reserve them
for navigation. Text inputs keep their native editing keys.

| Key | Effect |
| --- | --- |
| Up, Down, Home, End | Move through visible rows |
| Right, Left | Expand or enter, collapse or leave |
| Enter on a tree row | Move focus to details without running anything |
| Tab, Shift+Tab | Move between controls |
| Enter or Space on a focused button | Activate that button |
| Escape | Leave the current control, then clear search, then return to the tree. Keep drafts until explicit discard. |

**Watch and plot.** Preserve [watch behavior](desktop.md#watches-and-plots).
Validate a replacement rate or binding before dropping the old reader.
A failed edit leaves the old schedule and history intact.

**Tuning.** Keep one draft per tab and capability. Selecting a different
field in that record keeps the draft. **Apply** stays disabled without
a valid baseline. Editing a direct RAM value retains the firmware
validation warning. Keep sets, pinned trials and comparison in the
existing tuning tools. Opening the Parameters filter performs no read,
including when only one record exists.

**Procedures and actions.** Open an argument form before invoking, even
for an empty argument list. Validate locally before enabling **Invoke**.
Opening Console or Tasks reveals the existing panel. **Start** and
**Stop** stay in that panel. Diagnostics use the owner's cached facts.

**Readiness.** Unavailable entries stay discoverable. Check each operation
separately. A blocked write must leave a usable read accessible.

| State | Behavior |
| --- | --- |
| Available | Enable when local inputs and permissions allow it. |
| Unknown | Show unchecked. Allow an explicit first attempt only for actions whose contract permits it, such as RTT or task trace. An unknown catalog binding cannot execute. |
| Blocked | Disable the affected action and give the reason and remedy in details. |
| Unsupported or unbound | Explain the missing route in details. |

An active reader always retains **Stop**, including when it holds the
exclusive resource. After disconnect, disable new device operations and
keep history accessible. Displaying an action grants no permission to
execute it. The session MCP and web gateway keep their current limits.

## Rollout

1. **Index and collisions.** The core index keeps declarations separate
   and exposes operations per selection. The CLI sorts siblings when
   printing the index. The desktop assigns stable slots on demand.
2. **Lazy desktop.** The Signals tree pages children and searches across
   collapsed branches. Workspace restore, formulas, chart inputs and
   automation resolve signals independently of visible rows.

Planned work continues with the desktop interaction above.

3. **One Browser.** Replace modes with filters and the shared details
   pane. Remove reads on navigation in the same change. Reuse the current
   parameter editor and console and task panels. Extend
   [desktop watch references](desktop-ipc.md#proposed-tree-integration)
   so agents can address colliding paths.
4. **Further clients.** Add procedure details when a desktop invocation
   flow exists. Use the same index for the web viewer's permitted catalog.
   Extend MCP traversal separately if clients need field-level results.

Preserve CLI text ordering, structured output, existing MCP calls and
workspace files. Keep the current automation keys where their controls
survive. No firmware change, new daemon endpoint, cross-session merging,
partial record writes or persisted expansion state is required.

### Acceptance checks

| First slice | Expected result |
| --- | --- |
| Two IDs, one path | Both desktop rows survive in either declaration order. CLI output retains both IDs. |
| Record field and declaration at the same path | Each resolves to the right capability and selection in either order. |
| Scalar with declared descendants | The scalar is selectable and expandable. A second scalar at that path cannot claim the children. |
| Firmware named Session or `read_rtt_up` | Group, capability and owner action keep distinct references. |
| Record read and write, scalar subscription | A field has read and write metadata only. The root retains all signatures. |
| First subscription blocked, second available | Automatic choice respects clock and rate. A blocked pinned route stays blocked. |
| Unbound declaration or unknown binding | Visible, with no executable catalog operation. |
| Counting mock source | Zero provider calls from construction, lookup and expansion. |
| Append a capability while plotting | Existing chart inputs and watch settings keep their original signals. |
| CLI and desktop regressions | Existing tree, map and native control checks pass. |

For the lazy browser, test a large nested array with a match outside the
first page. Verify that an unexpanded workspace input restores, clearing
search restores the previous folds and a changed schema cannot retarget a
watch.

For the unified Browser, use a counting daemon fixture to check that navigation,
including parameter expansion and type-ahead, produces zero target reads.
Test the PI edit and cancel flow, duplicate-path automation, a console-only
session, keyboard focus, disconnect and both theme variants.
