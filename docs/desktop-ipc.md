# Local desktop inspection

Inspect the same chart that an operator sees while the desktop keeps its
probe connection. The CLI and MCP adapter read the desktop model. They
cannot open files, attach probes, change polling, edit charts or write memory.

## Share one tab

Choose **Workspace → Share this tab locally → Start sharing** in a live,
replay or offline tab. Look for **Shared** in its title. Sharing follows
that tab across focus changes. Other tabs stay private, even on the same
session.

**Any local application running as your user can read shared tabs.**
An assistant may forward data to its provider. This includes names,
formulas, chart readouts and watch values, including newly added watches.
Freezing a chart still exposes the latest watch values. Use
[Copy snapshot](desktop.md#share-a-desktop-snapshot) for a one-time export
you can review first.

Choose **Workspace → Stop sharing** to revoke access. Closing the tab,
replacing its document or quitting the desktop also ends sharing. Reopening
a workspace starts private. Each new share gets a different `share_id`.
Revocation cannot recall data already delivered.

## Inspect from a shell

Build the CLI and open a demo desktop from the repository root.

```sh
cargo build -p verlet-cli --locked
cargo run -p verlet-desktop --features mock --locked
```

Share a tab, then run the CLI in another terminal. The examples assume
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
| `desktop_list_views` | None | Shared tabs with source kind, workspace label, page, selection state and share ID |
| `desktop_get_snapshot` | Required `share_id`, optional integer `chart_id` | The current snapshot of that tab or chart |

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
through any nested formulas and its cursor selection. Host diagnostics can
contain file paths or probe details. The desktop withholds free-form error
messages and lists the affected fields in `omitted`. Signal paths and
user-entered text remain visible.

The desktop starts one local listener on its first share. The last revoke
shuts it down. Each instance uses a random UUID. Clients rediscover instances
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
{"protocol":"verlet.inspect.v1","op":"snapshot","share_id":"12b0687d-e5b5-41bb-880f-b5daf4353169","chart_id":2}
```

Replies carry `protocol`, `ok` and either `result` or `error`. The CLI
prints the result alone or a structured error on stderr with `--json`.
A missing or revoked share returns `share_unavailable`. A missing chart
returns `chart_unavailable`. On `too_large`, use the supplied chart IDs
to narrow the request. Retry `busy` or `timeout` after the desktop responds.

The desktop limits requests to 16 KiB, replies to 1 MiB and active requests
to eight. The client has a two-second deadline. MCP limits the structured
payload to 64 KiB. The UI resolves grants and captures immutable buffers.
Workers count visible events and encode replies. Revoking a tab cancels
in-flight requests, including lists. Repeat an interrupted inspection of
another tab.

## Planned history queries

The current tools expose readouts and window counts. Use [MCAP](recording.md)
for sample histories. A future focused snapshot could retain the exact
windows under a short-lived `capture_id`. The proposed `desktop_get_history`
tool and `verlet desktop history` command would take the share ID, capture
ID, chart ID and exact trace key.

For example, this query would request up to 64 observations from a 100 ms interval.

```json
{
  "share_id": "12b0687d-e5b5-41bb-880f-b5daf4353169",
  "capture_id": "66cb5303-dacf-4763-9d58-97daa91f20d7",
  "chart_id": 2,
  "key": "motor.speed",
  "start_us": "1500000",
  "end_us": "1600000",
  "limit": 64
}
```

### History semantics

Use the same immutable raw or calculated buffers and window bounds the desktop
used for the focused snapshot. A freeze, seek, formula edit or advancing live
edge must never change an existing capture. Only retain events for visible,
bound traces of a visible chart. Report unavailable or pending traces explicitly.
Never read the rest of an MCAP file, evaluate a new expression or start a watch.

- Default to the chart's inclusive window. Optional `start_us` and `end_us`
  narrow it on the chart's source clock. Reject reversed or out-of-window
  bounds. Keep events with equal timestamps in their original order.
- Return the newest 128 events by default, at most 512, in chronological
  order. Include clock, requested bounds, matching count, returned count,
  `limited` and `truncated`. The first flag describes this response's limit.
  The second reports incomplete retained history as in the chart window.
- Reuse snapshot observations, including gaps, invalid results, warm-up,
  exact scalar widths and decimal strings. No interpolation or downsampling.
  Full exports belong in [MCAP](recording.md).
- Retain at most four captures per desktop for 30 seconds each, with a
  proposed 32 MiB total budget including referenced inputs. Evict oldest
  first. If one chart cannot fit, report history unavailable and still
  return its summary. Expired or evicted IDs return `capture_expired`.
  Fetch a new snapshot to proceed. Revocation invalidates all its captures.
