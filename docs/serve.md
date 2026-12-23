# Run Verlet without the desktop

`verlet serve` opens a read-only live viewer on the machine connected to the board. The
browser, CLI and [MCP adapter](#mcp-session-tools) share the same
[daemon session](daemon.md). The daemon owns the probe or serial port and schedules
acquisition. No desktop process or account on a hosted service is required.

The [public web app](https://hxyulin.github.io/verlet/app/) replays files.
For live data use the local link printed by the CLI.

## Quick start

These commands need a build from this checkout. The published
`0.1.0-alpha` binaries predate `serve`. For a source build, follow the
[bundle instructions](#packaging) first.

Start a temporary PI controller without a board in a build with the
`mock` feature enabled.

```sh
verlet --mock --target pi-demo serve
```

Open the full URL in the terminal, including the part after `#`. Watch
the speed field of `motor.state` at 100 Hz. Use the session ID from that
terminal to read `motor.config` from another shell. Select **Stop watching**
in the signal menu or close the tab to release its watch. Press Ctrl-C in
the original terminal to release the target.

For a real board, use the same [layout arguments](guide.md#inspect-a-hardware-layout)
as `attach`. Replace the selector from `verlet probes` and use the ELF
matching the board. Read the [attachment notes](probe-rs.md) first.

```sh
verlet --chip STM32H723VG --probe "$probe" --elf app.elf serve
```

A board with the [firmware runtime](guide.md#connect-over-serial) can
also feed the viewer directly. The command releases the serial session
when you stop the server.

```sh
verlet serve --serial /dev/ttyUSB0 --baud 921600
```

### Keep a session running

Use `attach` when other clients or recording jobs should keep running
after you close the viewer.

```sh
session=$(verlet --mock --target pi-demo attach)
verlet serve --session "$session"
# After Ctrl-C the same session is still available.
verlet read motor.config --session "$session" --json
verlet detach "$session"
```

| Option | Effect |
| --- | --- |
| `--session <id>` | Join a session created by this OS user. Supply either the ID or attachment options. |
| `--port <n>` | Bind to 127.0.0.1 on port 8740 by default. Use 0 for an available port. |
| `--json` | Print the session ID, port and paired URL for a launcher. Keep the output private. |
| `--assets <dir>` | Load the viewer from a trusted build directory instead of embedded assets. |
| `--origin <url>` | Allow an exact additional browser origin for a [reverse proxy](#external-access). |

The link contains a reusable pairing code. Anyone with the code who can
reach the listener can read this session and start watches. New watches
can increase probe traffic. Stop and restart the command to invalidate a
leaked link. The gateway cannot attach another target on a browser's behalf,
change parameters, add memory declarations, invoke procedures or open
recording jobs.

Up to four tabs can watch the session at once. Each tab plots one field
and keeps up to 60 seconds or 65,536 events, whichever comes first.
When a slot opens, a waiting tab retries automatically.

## MCP session tools

An agent can connect directly to a session over stdio. It needs neither
the web gateway nor a browser.

```json
{
  "mcpServers": {
    "verlet-bench": { "command": "verlet", "args": ["mcp", "--session", "<id>"] }
  }
}
```

Replace `<id>` with the ID from `verlet attach` or `verlet sessions`. The
adapter exposes `session_status`, `session_list_signals`, `session_read`,
`session_sample` and `session_history`. These tools are read-only. See the
[tool arguments and limits](desktop-ipc.md#connect-an-assistant-to-a-daemon-session).
Plain `verlet mcp` continues to address shared desktop views.
A session ID never silently follows a replacement board.

## External access

Verlet always listens on loopback. For a remote bench, use an SSH
tunnel and open the printed URL on the viewing machine.

```sh
ssh -N -L 8740:127.0.0.1:8740 bench
```

For agent-only work, the [remote CLI](guide.md#use-a-remote-probe-over-ssh)
carries MCP over SSH without a port forward. Run
`verlet --remote bench mcp --session "$session"` on the viewing machine.

An existing HTTPS reverse proxy can also forward the root path and
WebSocket upgrades to the same loopback listener. Preserve the browser's
`Origin` and `Host`. If the proxy rewrites `Host` to the loopback address,
send the original host in `X-Forwarded-Host` or `Forwarded: host=…`.
Allow the exact trusted origin, including any non-default port.

```sh
verlet serve --session "$session" --origin https://bench.example.org
```

Open the printed link for your proxy. The page connects to `/ws` on
its own origin. Configure access controls and TLS in your proxy.
[Tailscale Serve](https://tailscale.com/docs/features/tailscale-serve)
is one option. Verlet never runs a proxy command or changes its settings.

## Browser gateway

```text
Browser ── HTTP + WebSocket ── verlet serve ──┐
Agent ──── MCP stdio ───────── verlet mcp ────┼── local IPC ── verletd ── probe
Shell ──────────────────────── verlet CLI ────┘
```

Each paired WebSocket gets a separate daemon connection. The gateway
loads a fixed list of assets at startup. It serves the live viewer at
`/`, the replay page at `/replay` and the socket at `/ws`. A browser cannot
supply a host filesystem path.

1. Check the HTTP authority and require the matching browser origin
   on upgrades. Pair with the 128-bit code as the first text message.
   The page removes the fragment and keeps the code in tab session storage.
2. Carry one `verlet.session.v1` message per binary WebSocket message.
   The client sends `Hello`, receives `Welcome` and sends an empty `Open`
   for the gateway to bind to its session. Only local IPC uses the
   length prefix.
3. Decode and re-encode requests. Allow only `open`, `close`, `catalog`,
   `read`, `read_many`, `watch`, `unwatch`, `status` and `diagnostics`.
   Reject other operations even if a client constructs a request by hand.
   Omit CAN observer layouts from catalog requests. Their RAM addresses
   stay with local clients.

### Slow browsers

The browser sends `ack N` in a text message after processing binary
messages. N counts messages on this connection starting with `Welcome`.
The gateway pauses that connection at 32 unacknowledged messages or
4 MiB. It closes the socket if the queue stalls for 30 seconds.
If the subscription history wraps, the
slow reader gets a `buffer_overrun` gap. Other readers can keep up.

### Portable messages

The [wire crate](../crates/verlet-wire) supplies both Protobuf schemas.
The daemon and recording crates re-export the messages at their previous
paths. Fallible wire conversions now return `verlet_wire::Error`, which
converts to `verlet_recording::Error`. Callers that explicitly name the
old return type may need to convert it.

## Recovery

| Event | Action |
| --- | --- |
| Local port busy | Pass `--port 0` to use a free port. |
| Pairing fails | Copy the current link again, including the fragment. |
| Device disconnected or session detached | Attach again and use the new session ID. |
| Browser paused or disconnected | Treat the missing interval as a gap. Use a daemon recording for continuous evidence. |
| Daemon exits during a CLI write | Check the value after reattaching. A lost reply is an unknown outcome. Do not retry automatically. |

## Packaging

Build the [web assets](web.md#build) first. The same Wasm module powers
the static replay page and the local viewer. Only the local bundle
includes the live entry point. Choose one of these commands from the
repository root.

```sh
# Load a local viewer at startup while working on the UI.
cargo run --locked -p verlet-cli --features mock -- --mock serve --assets target/web-dist

# Embed the bundle in a standalone binary.
VERLET_WEB_DIST="$PWD/target/web-dist" cargo build --release --locked -p verlet-cli --features mock
```

A normal source install has no embedded viewer. Supply `--assets` to use
`serve`. Other CLI commands and MCP work without any web assets.
The [release workflow](../.github/workflows/release.yml) prepares one
bundle for all platform builds and tests the extracted executables.

## Future work

Browser writes and recording controls are outside this version. MCP
tuning would require a separate grant, checked baselines and explicit
handling of unknown outcomes. A future shared analysis library could
apply the desktop measurements to a bounded MCP capture or browser
history. Until then, clients share acquisition and keep their own
display history. Use [MCAP](recording.md) for evidence both can reopen.
