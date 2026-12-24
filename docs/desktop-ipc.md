# Local desktop inspection and control

The CLI and MCP adapter can inspect charts, measure a captured interval,
navigate tabs and edit a running Verlet desktop. The desktop owns the probe
and applies changes through the same model as the native controls.
Clients cannot open files, attach a probe, specify new memory addresses
or enable writes. A client can suggest a name for a workspace or recording.
You choose the file and confirm the save on the desktop.
Clients can apply an existing
[debug-ram parameter](parameter-tuning.md#edit-a-scalar-in-ram) directly
to its selected address. Check `write_binding` before applying an edit.

## Share the desktop

Sharing starts off. Turn on **Share → Share all tabs with local apps** once.
The top bar then shows **Sharing**. This covers every live, replay
and offline tab in this desktop instance, including tabs you open later.
Direct controls run immediately. [Prepared actions](#prepare-an-action-for-review) wait for you.

**Any local application running as your user can read and control the desktop.**
This includes formulas, visible chart history, diagnostics and latest
watch values, even when charts are frozen. Clients can explicitly apply
[live parameter changes](parameter-tuning.md#shared-desktop-cli-and-mcp)
and add watches that increase probe traffic. An assistant may forward data
to its provider. For a one-time export you can review first, use
[Copy snapshot](desktop.md#share-a-desktop-snapshot).

Turn the same switch off to stop inspection and invalidate all captures.
Closing a tab retires its `share_id` and leaves sharing on, even if no tabs
remain. Reopening a tab or switching sharing off and on gives it a new ID.
Stopping sharing discards pending requests and leaves applied edits and running watches in place.

## Inspect from a shell

Build the CLI and open a demo desktop from the repository root.

```sh
cargo build -p verlet-cli --locked
cargo run -p verlet-desktop --features mock --locked
```

Enable sharing, then run the CLI in another terminal. The examples assume
`verlet` is on your PATH. You can also use `target/debug/verlet` directly.

```sh
verlet desktop list
verlet desktop list --json
verlet desktop snapshot <share-id>
verlet desktop snapshot <share-id> --chart <chart-id> --json
```

For a single overview, `verlet doctor --json` returns both `sessions` and
`desktop.views`. Live desktop rows include `target` and `owner`. Only
`joined_service` rows include a `session` ID. The other owners are
`desktop` and `private_service`. Older desktops can omit these fields.

Replace the placeholders with a share ID from the list and a numeric chart
ID from the snapshot. The CLI rejects target and probe options for these
commands. A closed desktop gives an empty list. Check `partial` before
assuming every running instance responded.

For a flat plot, compare `snapshot.source.frozen`, the watch's `latest`
observation and the corresponding trace's `window.displayed`. Match by
`key`. A pinned cursor, replay playhead, pending calculation or gap can
explain the difference. A background tab may retain old observations.
`captured_unix_us` tells when the desktop inspected the model.

## Control a tab

Close the Share dialog after enabling sharing. Copy a `share_id` from
`verlet desktop list` and substitute it for `<share-id>`. These commands use
the demo. Each supports `--json`.

```sh
verlet desktop select <share-id>
verlet desktop signals <share-id> --search drive.status
verlet desktop watch <share-id> --path drive.status.mode --hz 100 --binding telemetry
verlet desktop plot <share-id> --key speed
verlet desktop formula <share-id> --key magnitude --expression 'abs(speed)' --chart 1
verlet desktop focus <share-id> --chart 1
verlet desktop freeze <share-id>
verlet desktop snapshot <share-id> --chart 1 --json
```

- **Select** changes the active tab. Commands that change a view require
  that tab to remain selected. Close any open dialog first. Offline tabs
  support selection and snapshots. Charts require a live or replay tab.
- **Signals** lists up to 32 matching catalog paths or recorded tracks.
  Pass `--page-offset` with `next_offset` to continue. The live list covers
  subscribable fields even inside collapsed branches. Listing a page leaves
  the Browser and its selection alone. Use an indexed path such as
  `motors[83].speed` to narrow the results. Use the desktop symbol browser
  to add fields from an ELF. Replay tracks already have keys.
- **Watch** subscribes to one new live path at the requested rate, resumes
  live display and plots it. The path must identify exactly one subscribable
  field. When paths collide, [name the signal by capability](#name-one-of-several-signals).
  The reply gives its key and chart ID. Existing watches keep their settings.
  A new watch does not join a recording in progress.
- **Plot** and **formula** create a chart unless you pass `--chart` to add an
  overlay. Use exact keys from the snapshot or signal list. Formula keys must
  be new. The desktop checks types, units, clocks and available axes before
  applying the edit. Use `undo` to revert a chart edit and Save to keep it. Undoing a plot leaves its watch running.
- **Focus** maximizes a chart. Omit `--chart` to restore the stack.
  **Freeze** pauses the display while live acquisition continues. **Resume**
  follows the live edge or starts playback.

To position A and B, use source timestamps inside the visible chart window.
The desktop pauses and returns the actual times after snapping to finite
samples. Replace the placeholders with times from the focused snapshot.

```sh
verlet desktop cursors <share-id> --chart 1 --key speed --a-us <a> --b-us <b>
verlet desktop focus <share-id>
verlet desktop resume <share-id>
```

For a [multi-input formula](multi-input-formulas.md), specify the raw driver
key. Other timelines require exact timestamp matches by default. Repeat
`--previous KEY=MAX_AGE_US` to permit bounded older samples. For example,
with the tracking workspace open, use the following command.

```sh
verlet desktop formula <share-id> --key residual --expression 'measured - command' --driver measured --previous command=5000
```

A timeout or disconnect can lose the reply to an applied edit. Inspect the
tab before retrying. The client never retries a command automatically.

### Name one of several signals

Two entries of the [capability tree](capability-tree.md) can display the
same path. For example, both of these display as `motor.state.speed`.

| Capability ID | Selectors |
| --- | --- |
| `motor.state` | Field `speed` |
| `raw.speed` | None |

Each live result from `signals` carries `capability` and, for a field or
element, `select`. Pass that pair to `watch`. It names exactly one signal,
even before the signal has a chart key.

```sh
verlet desktop watch <share-id> --capability motor.state --select speed --hz 100
```

The text listing ends each line with these arguments. MCP takes the typed
steps from the listing unchanged.

```json
{"share_id":"<share-id>","capability":"bank.motors","select":[{"index":3},{"field":"speed"}],"rate_hz":50}
```

A watch takes either form, never both. A path that several signals display
is rejected. A signal that already has a watch keeps it. Use its key with
`plot`, or [prepare a change](#prepare-an-action-for-review). Replay
tracks have keys and no capability. The reference adds no permission to
read, subscribe or write.

### Edit a chart

Take a snapshot first. Use its chart ID and trace key. Labels can change.

```sh
verlet desktop edit <share-id> --chart 1 rename "Wheel speed"
verlet desktop edit <share-id> --chart 1 rename "Measured" --key speed
verlet desktop edit <share-id> --chart 1 color speed '#f80'
verlet desktop edit <share-id> --chart 1 resize 2
verlet desktop edit <share-id> --chart 1 copy speed
verlet desktop undo <share-id>
verlet desktop show <share-id> states
```

Palette names follow the theme. For a fixed orange, `#f80`, `#ff8800`,
`rgb(255 136 0)` and `hsl(32, 100%, 50%)` produce the same `color`
in the snapshot. Quote colors in the shell.

- `show` and `hide` take a trace key and clear solo mode. `solo` without
  a key restores visibility settings. `remove` takes a trace off this
  chart and leaves the watch running.
- `move` and `copy` take a key and an optional destination chart ID.
  Omit the destination to start a chart.
- `duplicate`, `up`, `down` and `close` act on the chart. `resize` accepts
  heights 1 through 4. API and desktop edits share undo history.
- Top-level `show` accepts `browser`, `watches` (live only), `charts`,
  `states` or `model`. On replay, `verlet desktop seek <share-id> 1500000`
  pauses 1.5 seconds into the file. Use `source.duration_us` as the upper
  bound. Chart cursors use the trace's own clock.

### Prepare an action for review

Only the desktop user can accept or cancel a proposal. Try one command
at a time on the selected live tab.

```sh
verlet desktop prepare <share-id> record "Wheel step"
verlet desktop prepare <share-id> save-workspace "Wheel bench"
verlet desktop prepare <share-id> update-watch speed 50 --binding telemetry
verlet desktop prepare <share-id> trigger speed --level 10 --hysteresis 0.5 --before-ms 200 --after-ms 800
verlet desktop prepare <share-id> stop-watch speed
verlet desktop prepare <share-id> remove-watch speed
```

With `--json`, a reply with `awaiting_confirmation: true`
means the desktop displayed a request. The snapshot includes `pending` while
it waits. Further view changes return `busy`. There is no confirm command.
After dismissal, check `source.watches`, `source.recording`, `source.trigger`
or the workspace again. Dismissal alone does not establish success.

- Suggest a file name of up to 80 bytes using letters, numbers, spaces,
  hyphens and underscores. Verlet adds the extension. The user confirms
  the destination in the native file picker. Save also works on replay.
- Updating a watch replaces history and can restart a stopped watch.
  Omit `--binding` to keep the current binding.
- A trigger defaults to a rising edge. Use `--falling` for a falling edge.
  Omit level and hysteresis for a boolean. Clear any existing trigger or
  capture before preparing a new one.
- Stopping a watch keeps its history. Removing it also deletes dependent
  formulas. Review the affected names before confirming.

## Connect an assistant

Configure an MCP host to launch the CLI over
[stdio](https://modelcontextprotocol.io/specification/2026-07-28/basic/transports).
For hosts that use an `mcpServers` configuration, replace the command with
the absolute path to the built executable if the host cannot find it.

```json
{
  "mcpServers": {
    "verlet": { "command": "verlet", "args": ["mcp"] }
  }
}
```

| Tool | Arguments | Result |
| --- | --- | --- |
| `desktop_list_views` | None | All tabs on shared desktops with source kind, workspace label, page, selection state and share ID |
| `desktop_get_snapshot` | Required `share_id`, optional integer `chart_id` | The current snapshot. Pass a chart ID to capture its history. |
| `desktop_get_history` | `share_id`, `capture_id`, `chart_id`, `key`. Optional `start_us`, `end_us`, `limit` | Typed observations from the captured window |
| `desktop_analyze` | Same capture and bounds as history, without `limit` | Measurements, frequency estimate and spectral peaks |
| `desktop_list_signals` | `share_id`, optional `search` and `offset` | Catalog paths, capability IDs, selectors, keys, types, units and binding IDs |
| `desktop_list_parameters` | `share_id` | Live parameter fields, limits, units and access |
| `desktop_read_parameter` | `share_id`, `id` | Active value and an edit ID when writable |
| `desktop_apply_parameter` | `share_id`, `id`, `edit_id`, `changes` | Explicitly apply a complete live value and check readback |
| `desktop_parameter_status` | `share_id`, `edit_id` | Check an attempt without writing |
| `desktop_preview_parameter_set` | `share_id`, `set` | Compare a typed set and return a plan ID |
| `desktop_restore_parameter_set` | `share_id`, optional `attempt_id` | Preview the captured baseline or undo verified changes |
| `desktop_apply_parameter_set` | `share_id`, `plan_id`, `ids` | Start sequential writes for explicit rows |
| `desktop_parameter_set_status` | `share_id`, `attempt_id` | Check progress or read the final report |
| `desktop_cancel_parameter_set` | `share_id`, `attempt_id` | Stop unsent writes |
| `desktop_select` | `share_id` | Select a tab |
| `desktop_show` | `share_id`, `destination` | Reveal a panel or analysis page |
| `desktop_seek` | `share_id`, `position_us` | Pause at a file-relative position |
| `desktop_edit` | `share_id`, `chart_id`, `edit` | Make one undoable chart edit |
| `desktop_undo` | `share_id` | Undo the last chart edit |
| `desktop_prepare` | `share_id`, `proposal` | Request desktop confirmation |
| `desktop_focus` | `share_id`, optional `chart_id` | Maximize a chart or show all charts |
| `desktop_freeze`, `desktop_resume` | `share_id` | Pause or resume the selected view |
| `desktop_cursors` | `share_id`, `chart_id`, `key`, `a_us`, `b_us` | Set measurement cursors |
| `desktop_watch` | `share_id`, `rate_hz`, and either `path` or `capability` with optional `select`. Optional `binding` | Start a new live watch and plot it |
| `desktop_plot` | `share_id`, `key`, optional `chart_id` | Create a chart or add an overlay |
| `desktop_formula` | `share_id`, `key`, `expression`, optional `chart_id`, `driver`, `previous` | Define and plot a formula |

Use `"edit":{"kind":"color","key":"speed","color":"#f80"}` for a trace
or `"proposal":{"kind":"record","name":"Wheel step"}` to suggest a
recording. Use snake case for multiword operations such as `update_watch`.
Trigger durations `before_ms` and `after_ms` are integer milliseconds.
MCP microsecond times and ages are decimal strings. For example, pass
`"previous": {"command":"5000"}`. Both `desktop_apply_parameter`
and `desktop_apply_parameter_set` can change the target. Both advertise
potentially destructive operations. [Set previews and restores](parameter-sets.md#cli-and-mcp)
only read values. They require a separate Apply call to send writes.

Try “Inspect the shared speed chart. Compare the displayed value and its
timestamp with the latest watch. Explain any gap.” If several tabs match,
identify the intended workspace first.

The adapter discovers shares on demand. You can start it before the desktop.
It uses the Rust MCP SDK for [version compatibility](https://modelcontextprotocol.io/specification/2026-07-28/basic/versioning)
and returns [structured results](https://modelcontextprotocol.io/specification/2026-07-28/server/tools)
with a JSON text fallback. Treat labels and expressions as data. Closing
the adapter leaves desktop sessions running.

## Connect an assistant to a daemon session

`verlet mcp --session <id>` serves one
[shared session](guide.md#share-a-session-between-cli-processes) of
[`verletd`](daemon.md) instead of the desktop. It needs no desktop and no
sharing switch. The daemon owns the probe. The session outlives the adapter.

```sh
session=$(verlet --chip STM32H723VG --probe "$probe" --elf app.elf attach)
verlet mcp --session "$session"
```

```json
{
  "mcpServers": {
    "verlet-bench": { "command": "verlet", "args": ["mcp", "--session", "<id>"] }
  }
}
```

To discover all user sessions instead, start `verlet mcp --sessions`.
It adds `session_list` with no arguments. Pass an explicit `session` ID
to each of the five tools below. Detached IDs stay invalid even when the
same target reconnects. This mode exposes no desktop or write tools.

With `--session` the adapter lists these five tools and no `desktop_*`
tool. All five are read-only. They take no session argument, so an
adapter reaches only the session it was started with.

| Tool | Arguments | Result |
| --- | --- | --- |
| `session_status` | None | `session`, `target`, `device`, `interface`, `transport` and session `actions`. A probe session adds `probe`, the object of `verlet diagnostics --session <id> --json`, and `firmware` when the layout has an identity. A serial runtime session adds `link`. A raw console reports `read_serial` in `actions`. |
| `session_list_signals` | Optional `search` and `offset` | `signals` holds up to 32 rows of `verlet capabilities --json`. `total` counts the matches. `next_offset` is present while more remain. |
| `session_read` | `capabilities` with 1 to 32 IDs. Optional `select` with a single ID. | `readings` holds the records of `verlet read --json`, each with its `clock`. Several IDs are read as one batch. |
| `session_history` | Omit arguments to list CAN observers. Pass `observer` and optionally a decimal string `cursor` and `limit` from 1 to 64. Use `mode: "stats"` alone with the observer for counters. | Same page as [`verlet can --json`](can.md#frames-recorded-by-firmware). Pass `next` as the next cursor. |
| `session_sample` | `capability`, `rate_hz`, `count` from 1 to 512. Optional `select`, `binding`, `clock` and `timeout_ms` from 1 to 10,000. | `declaration` holds the schema, stream and clock records of `verlet watch --jsonl`. `events` holds its sample and gap records in order. `complete` and `ended` say how the capture stopped. |

Start with `session_status` to see the [session actions](session-map.md#action-contracts)
without listing every symbol. An action marked `inspect_only` describes
what another client can do. Session MCP has no tool to read console bytes or
reserve a task reader. Use `session_list_signals` for the typed catalog.

`select` is the path that `--select` takes, such as `speed` or
`motors[1].current`. `search` matches part of an ID or path and ignores
case. `firmware` has the fields of the desktop snapshot: `health`,
`expected_build_id`, `confirmed_build_id`, `boot_id` and
`last_confirmed_ms_ago`. Times, sequence numbers and 64-bit values are
decimal strings.

**Sampling.** `session_sample` starts a watch, collects events and drops
the watch. A gap counts as one event. The watch shares its source with
compatible watches of other clients, so an agent and `verlet watch` see
the same instants and values. Sequence numbers start at zero for each
watch. A new watch can increase probe traffic for every reader.

| `ended` | The capture stopped because |
| --- | --- |
| `count` | It holds `count` events. Only then is `complete` true. |
| `timeout` | `timeout_ms` passed. The default is the time `count` samples take at `rate_hz` plus one second, at most 10 seconds. |
| `size` | The next event would pass the result limit. |
| `closed` | The source ended its schedule. |
| `interrupted` | The watch failed, for example after `verlet detach`. |

An interrupted capture ends with a gap record that carries the daemon's
`code` and `reason`. Its `count` and `time_us` are null, because the
adapter cannot know them. The adapter never continues a capture on a new
connection. Sample again for a new one.

**Limits and errors.**

- A result holds at most 64 KiB of JSON. A listing page ends early to
  fit. A read, or a single event, beyond the limit fails with `too_large`.
- A failed tool sets `isError` and returns `code` and `message` with the
  CLI's codes, such as `unknown_capability`, `invalid_rate` and
  `invalid_selection`. Arguments outside the schema are protocol errors.
- At most four calls run at once. Further calls wait. A cancelled sample
  stops collecting within 50 ms and drops its watch.
- The adapter connects on the first call and never starts the daemon.
  After a lost connection it reconnects once. A detached session, or an ID
  from an earlier daemon, returns `unknown_session`. Run `verlet attach`
  again and restart the adapter with the new ID.
- A listing from offset 0 reopens the session, so signals from
  `verlet add-signals` appear. Other calls keep the catalog of that open.
- The adapter refuses `session_read_parameter`, `session_write`,
  `session_invoke`, `session_recent_writes`, `session_record_start`,
  `session_recordings` and `session_record_stop` with `permission_denied`.
  The [design](serve.md#mcp-session-tools) reserves these names for write
  and recording grants. The command takes no target, probe or `--mock`
  options.

An agent with a shell runs as your user and can call
`verlet write --session` itself. The adapter only limits what MCP
requests can do. Any client may send what it reads to its provider.

## Snapshot and transport details

CLI JSON and MCP structured results use the same
[Rust types](../crates/verlet-inspect/src/lib.rs). A capture wraps the
`verlet.desktop.v1` object in `snapshot` and adds `share_id`, `scope`
and `omitted`. Chart scope includes the selected chart, its dependencies
through any nested formulas and its cursor selection. Diagnostics include
the original error text, which can contain file paths or probe details.
The `omitted` list is empty on these desktops.

Each desktop listens only while sharing is on. Each instance uses a random UUID. Clients rediscover instances
on each operation, ignore stale endpoints and reject duplicate share IDs.

- macOS and Linux use Unix sockets under `/tmp/verlet-<uid>`. Both ends
  check the directory owner, mode 0700 and peer UID.
- Windows uses local named pipes with a
  [logon SID access list](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights).
  Discovery files under `%LOCALAPPDATA%\Verlet\inspect` contain no tab
  data. The client checks the pipe owner before sending a request.

Each connection carries one UTF-8 JSON line in each direction. Keep the
connection open until the reply arrives. The desktop accepts these requests.

```jsonl
{"protocol":"verlet.inspect.v1","op":"list"}
{"protocol":"verlet.inspect.v1","op":"control","share_id":"12b0687d-e5b5-41bb-880f-b5daf4353169","command":{"action":"freeze"}}
{"protocol":"verlet.inspect.v1","op":"snapshot","share_id":"12b0687d-e5b5-41bb-880f-b5daf4353169","chart_id":1}
{"protocol":"verlet.inspect.v1","op":"history","share_id":"12b0687d-e5b5-41bb-880f-b5daf4353169","capture_id":"66cb5303-dacf-4763-9d58-97daa91f20d7","chart_id":1,"key":"speed"}
```

Replies carry `protocol`, `ok` and either `result` or `error`. The CLI
prints the result alone or a structured error on stderr with `--json`.
A missing or revoked share returns `share_unavailable`. A missing chart
returns `chart_unavailable`. On `too_large`, use the supplied chart IDs
to narrow a snapshot or lower the event limit for history. Retry `busy` or `timeout` after the desktop responds.

The desktop limits requests to 16 KiB, replies to 1 MiB and active requests
to eight. The client has a two-second deadline. MCP limits the structured
payload to 64 KiB. The UI resolves open tabs and captures immutable buffers.
Workers count visible events and encode replies. Turning sharing off
cancels in-flight replies, including lists.

## Query captured history

Take a snapshot with `--chart` or pass `chart_id` to `desktop_get_snapshot`.
Use the returned `capture_id` and the exact `key` from
`snapshot.charts[0].traces`. A full-tab snapshot lists chart IDs without
retaining events. The clipboard export stays unchanged.

The demo’s first chart exposes the `speed` trace. Replace the two ID
placeholders with the share ID and the capture ID from the focused snapshot.

```sh
verlet desktop snapshot <share-id> --chart 1 --json
verlet desktop history <share-id> <capture-id> --chart 1 --key speed --limit 64 --json
```

The capture holds the same observations even if the live edge advances,
the operator edits a formula or the replay seeks. A frozen chart supplies
the frozen window. Queries never read a newer watch buffer, rerun formulas
or seek in a recording.

The following `desktop_get_history` arguments select up to 64 events in
100 ms. Use `--start-us` and `--end-us` for the same bounds in the CLI.

```json
{
  "share_id": "12b0687d-e5b5-41bb-880f-b5daf4353169",
  "capture_id": "66cb5303-dacf-4763-9d58-97daa91f20d7",
  "chart_id": 1,
  "key": "speed",
  "start_us": "1500000",
  "end_us": "1600000",
  "limit": 64
}
```

### Reading a result

- Bounds default to the chart’s inclusive window. Use decimal strings for
  source-clock microseconds in JSON. Reversed or out-of-window bounds
  return `invalid_request`.
- `matching` counts events in range. `returned` counts the newest events
  included in `events`, in chronological order. Ties keep their source
  order. The default limit is 128. Valid limits run from 1 through 512.
- `limited` means the request omitted older matching events. `truncated`
  means the original chart window was incomplete. `pending` means the
  displayed calculation was still awaiting input.
- Samples preserve their scalar types and sequence numbers. Gaps, invalid
  results and warm-up events each count as one event. Gaps keep their count,
  code and reason. Use [MCAP](recording.md) for full exports.

### Measure the capture

```sh
verlet desktop analyze <share-id> <capture-id> --chart 1 --key speed --json
```

Use the same inclusive `--start-us` and `--end-us` bounds as history to
measure a smaller interval. Analysis runs on all retained events in the
interval, including events beyond the history reply limit. The worker
uses the desktop's [measurement and analysis algorithms](desktop.md#measure-a-time-interval)
with default crossing settings. It leaves the live view and replay position alone.

Min and max retain their original type, timestamp and sequence. Mean, RMS,
standard deviation and peak-to-peak use the desktop's decimal display precision.
Check the sample counts, `partial`, `pending` and `truncated`. An unstable
period or too few crossings leaves `frequency` empty. A gap, interrupted
formula input or irregular sampling can prevent a spectrum. Each unavailable
result has its own reason. A spectrum includes up to five peaks, their
prominence in dB and a possible fundamental when harmonics support it.

### Lifetime and availability

Each desktop retains up to four captures for 30 seconds each, with a
combined 32 MiB budget. It keeps only the visible raw and calculated events.
It evicts the oldest capture first. Reading a capture never extends its life.
On `capture_expired`, fetch a new focused snapshot. Closing a tab retires its
captures. Turning sharing off invalidates every capture in the desktop.

Only visible traces with a published window have history. Check
`visible`, `unavailable` and `window` if a key returns `trace_unavailable`.
If the chart has no published windows or exceeds the budget, the snapshot
still includes its summary and explains why in `history_unavailable`.
