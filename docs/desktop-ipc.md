# Local desktop inspection and control

The CLI and MCP adapter can inspect charts, measure a captured interval,
navigate tabs and edit a running Verlet desktop. The desktop owns the probe
and applies changes through the same model as the native controls.
Clients cannot make the desktop open files, attach a probe, specify new memory addresses,
enable writes or save workspaces. They can apply an existing
[debug-ram parameter](parameter-tuning.md#edit-a-scalar-in-ram) directly
to its selected address. Check `write_binding` before applying an edit.

## Share the desktop

Sharing starts off. Turn on **Workspace → Share all tabs locally** once.
The toolbar shows **Workspace · Sharing**. This covers every live, replay
and offline tab in this desktop instance, including tabs you open later.
There are no per-request prompts.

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
Stopping sharing leaves applied edits and running watches in place.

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

Close the workspace dialog after enabling sharing. Copy a `share_id` from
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
  Pass `--page-offset` with `next_offset` to continue. The live list contains
  subscribable paths already in the session. Use the desktop symbol browser
  to bind additional ELF fields. Replay tracks already have keys.
- **Watch** subscribes to one new live path at the requested rate, resumes
  live display and plots it. The reply gives its key and chart ID. Existing
  watches keep their settings. A new watch does not join a recording in progress.
- **Plot** and **formula** create a chart unless you pass `--chart` to add an
  overlay. Use exact keys from the snapshot or signal list. Formula keys must
  be new. The desktop checks types, units, clocks and available axes before
  applying the edit. Use the desktop's Undo for chart edits and Save to
  keep them. Undoing a plot leaves its watch running.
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
| `desktop_list_signals` | `share_id`, optional `search` and `offset` | Catalog paths, keys, types, units and binding IDs |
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
| `desktop_focus` | `share_id`, optional `chart_id` | Maximize a chart or show all charts |
| `desktop_freeze`, `desktop_resume` | `share_id` | Pause or resume the selected view |
| `desktop_cursors` | `share_id`, `chart_id`, `key`, `a_us`, `b_us` | Set measurement cursors |
| `desktop_watch` | `share_id`, `path`, `rate_hz`, optional `binding` | Start a new live watch and plot it |
| `desktop_plot` | `share_id`, `key`, optional `chart_id` | Create a chart or add an overlay |
| `desktop_formula` | `share_id`, `key`, `expression`, optional `chart_id`, `driver`, `previous` | Define and plot a formula |

MCP times and ages are decimal strings. For example, pass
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
