# Unified session capability map

Use the map to find out what a running attachment offers. Listing it
leaves the device alone, even when another client has a watch or trace
running. A probe with zero declared signals can still have a working
console.

```sh
# Use the session ID printed by verlet attach.
verlet capabilities --session "$id" --map
verlet capabilities --session "$id" --map --json
```

## One view per open session

A map combines the [typed catalog](capabilities.md#resolving-an-operation)
and a small list of session actions. It covers the interface this session
owns. Another port on the same board has its own session, even when the
target names match.

| Part | Source of truth | Identity within the session |
| --- | --- | --- |
| Target and route | The handle's `Target` and `Connection` | The attachment, scoped to its owner |
| Typed capabilities | `Session::discovery()` | `CapabilityId`, then `Operation` and `BindingId` |
| Session actions | Facts held by the owner | A typed action and its arguments, such as RTT up channel 1 |
| Client choices | The calling client | Local file, decoder, view and permitted controls |

Only the first three parts describe the session. Two readers of one RTT
channel can use different decoders. The CLI can have the matching ELF while
the desktop is still asking for it. Neither changes the other reader's map.

Catalog roles are hints. A signal with read and subscribe bindings stays
one entry even when the Browser lists it under both filters. A firmware ID
such as `console.rtt` cannot collide with a session action. Browser paths
and shortened symbol names are display labels.

The live catalog contains declared operations. Browse symbols and
peripheral registers separately before adding signals. Chart edits,
recording jobs and replay belong to their respective clients and services.

## Action contracts

The action name identifies the operation. Each action has its own
arguments, result, sharing rule and possible effects.

| Action | When to include it | What execution does |
| --- | --- | --- |
| `read_rtt_up` | An SWD attachment that can report RTT configuration | Reads bytes by channel and cursor. Readers share 64 KiB of host history per active channel. A tail request can drain up to 512 bytes and advance the target's read offset. |
| `read_history` | A session with [CAN observers](can.md#frames-recorded-by-firmware) | Reports `kind: "can"` and a source count. Each reader has an independent event cursor. Reading at the tail may read RAM. No target writes. |
| `read_serial` | A raw serial console attachment | Reports the baud rate and reads up to 4096 bytes by cursor from the shared 64 KiB history. The owner receives independently of reader requests. |
| `start_task_trace` | A serial runtime attachment with a trace reader API | Reserves the single daemon reader. Reading consumes structured task records. The first device reply establishes profiler support. |
| `inspect_probe` | Probe diagnostics are present | Shows the owner's clock and transfer counters. |
| `inspect_link` | Runtime link status is present | Shows the negotiated limits and link counters. |
| `inspect_firmware` | The probe monitors a build identity | Shows expected and observed identity and current health, including failure evidence. |

### Availability and effects

A status describes the last observation. Use reason codes for decisions.
The owner checks access, identity, bounds and ownership at execution time.

| State | Meaning | Example |
| --- | --- | --- |
| `unknown` | A required fact is missing. An explicit attempt may establish it. | `channel_unchecked`, `profiler_unchecked` |
| `available` | The last observation satisfied the prerequisites. | A valid RTT descriptor with an empty ring |
| `blocked` | A known prerequisite is missing or another reader owns the resource. | `rtt_disabled`, `trace_busy`, `identity_unavailable` |
| `unsupported` | This route cannot provide the operation. | `trace_unsupported` after a firmware refusal |

An SWD session has no serial task reader. A probe opened without RTT
reports `rtt_disabled`. Reconnect with `verlet attach --rtt` to read logs.
In Rust, configure `ProbeMemory::with_rtt` before building the layout and
use [`Runtime::attach_probe`](probe-rs.md). The manually polled
`ProbeTarget::attach` API has no RTT reader.

**Client access** can be narrower than session readiness. For example,
[session MCP](desktop-ipc.md#connect-an-assistant-to-a-daemon-session)
can describe a working RTT stream without offering a tool that advances
the target's read offset.

### Typed history

A client reads a bounded sequence by cursor. Storage stays private to the
provider. The Rust type `HistoryBatch<T, S>` carries events, source statistics,
the first retained position returned, a count of entries this reader missed
and a flag for more data. Pass `next()` to continue. CAN uses
`HistoryBatch<can::Event, can::Stats>`. An observer with zero slots still
reports counters.

RTT and raw serial use the same retention code with byte offsets. Their
actions keep their own effects and units. Reading RTT can update target RAM.
The task profiler has one consuming reader and keeps its exclusive action.

### RTT channels

The host accepts indices 0 through 31. The number of initialized channels
remains unknown until an explicit read checks the target. Merely opening
the panel or changing the channel input never reads RAM.

If a read of channel 0 finds two up channels, channel 1 is still unchecked.
The action as a whole stays `unknown` until all reported channels are ready.
Use the selected channel's status to decide whether to start a reader.

A missing signature during boot is retryable. If the signature disappears
or the channel count changes, the owner discards earlier validations.
An uncertain cursor store still blocks further drains on that channel
until reattachment. Each reader keeps its own
[history cursor](guide.md#read-an-rtt-console).

Text, hex and raw output need no metadata. A missing or mismatched ELF
blocks only the local `defmt` decoder.

### Task tracing

Firmware support and reader occupancy are independent. A free slot starts
as `unknown`. A successful device reply, even an empty batch, confirms
support. A `trace_unsupported` error establishes a refusal for this
attachment. A timeout supplies no such evidence.

Only the daemon reserves a reader slot. Local Rust clients that share a
session coordinate calls to `drain_trace` themselves.

While another reader holds the slot, Start reports `trace_busy`. The active
reader keeps its Stop control. When the reader releases the slot, the map
shows the last observed support state. Listing the map never reserves the
slot, rewinds the trace or fetches a record.

## Ownership and refresh

### Rust API

Call `Session::capability_map()` on an open handle. The local method reads
cached state. The daemon method returns a `Result` because it requests
status over IPC. The map borrows the target and the catalog iterator from
the handle and owns its short list of `SessionAction` values.

```rust
let map = session.capability_map()?;
for (capability, bindings) in map.capabilities {
    println!("{} has {} bindings", capability.id, bindings.len());
}
for action in map.actions {
    println!("{action:?}");
}
```

### Data flow

- Each open handle keeps an immutable catalog. Reopen to see newly added
  declarations. Existing watches keep their original bindings.
- The worker updates channel observations during RTT reads and profiler
  support during trace reads. The daemon supplies reader occupancy from
  its existing permit. The status reply carries these facts separately
  from [catalog pages](daemon.md#protocol-and-transport).
- Local sessions and daemon clients derive actions from the same owner
  facts. The desktop refreshes remote status in the background. A refresh
  preserves reader cursors, selected channel and dock position.
- An older daemon can omit observations. An explicit RTT address still
  identifies an enabled attachment. Without configuration evidence the
  client omits the action. Reconnect to a current daemon to get the full map.

A terminal identity change or disconnect ends live work. The desktop keeps
captured history visible. A new attachment starts with fresh observations
even at the same address.

## Client contract

**CLI.** The map requires an existing session. It conflicts with
`--catalog` and `--check`. The usual `capabilities --json` command still
returns an array. This example shows the `--map --json` object for an
RTT-only attachment before its first read.

```json
{
  "session": "a6ec2a32-f7aa-4615-916b-74c3bf78f891-1",
  "target": {
    "id": "STM32H723VG",
    "device": "probe",
    "interface": "debug",
    "transport": "swd"
  },
  "capabilities": [],
  "actions": [
    {
      "action": "read_rtt_up",
      "status": "unknown",
      "reason": "channel_unchecked",
      "sharing": "shared",
      "effects": ["advance_target_read_offset"],
      "channel_limit": 32,
      "history_bytes": 65536,
      "max_drain_bytes": 512
    },
    {
      "action": "inspect_probe",
      "status": "available",
      "effects": []
    }
  ]
}
```

The `capabilities` array retains full type tables and operation bindings.
For RTT, `up_count` and `channels` describe observed channels. Look up the
selected index before acting. A block on the whole route applies to every
channel.

**Desktop.** The [Session branch](desktop.md#inspect-a-session-map)
of the Browser lists the actions. The controls combine the owner's last observation with
the selected channel, local decoder and current reader.

**Session MCP.** Read `actions` from `session_status` without paging through
the catalog. For typed capabilities use `session_list_signals`, which
returns up to 32 rows per call within 64 KiB. An action marked
`inspect_only` has no corresponding execution tool. The desktop sharing
switch, private attachment tokens and web gateway retain their own access
rules.

## Scope

The [capability tree](capability-tree.md) describes how clients browse a
map, select fields and present actions.

The map runs on the host and needs no firmware changes. Serial
transmit, RTT down-channel writes, console recording and SWO remain future work.
