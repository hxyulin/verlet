# Proposed session daemon

The [architecture](architecture.md#one-owner-per-connection) calls for a
single owner per probe across processes. This proposal starts with two CLI
clients reading one probe through `verletd`. The desktop keeps its current
in-process [runtime](runtime.md) while the service is opt-in.

Today each process owns a [`Runtime`](../crates/verlet-core/src/runtime.rs).
The desktop holds one for all tabs. Each live CLI command creates one and
shuts it down on exit. Two processes cannot share a probe. A recording stops
when its desktop closes. A browser cannot open a probe through probe-rs.

The [first slice](#first-slice) is built in
[`verlet-daemon`](../crates/verlet-daemon/src/lib.rs) and the CLI. The
[guide](guide.md#share-a-session-between-cli-processes) shows the commands.
Everything after it is still a proposal.

## Decisions

| Question | Decision |
| --- | --- |
| What the daemon hosts | One `Runtime`, unchanged. Scheduling, sharing, history, gaps, the write reservation and the write journal stay in `verlet-core`. |
| What crosses the socket | Attach, open, catalog, read, watch, write, journal and recording jobs. |
| Desktop sharing | **Share all tabs locally** keeps its meaning and stays in the desktop. A session that the desktop attaches is private to it by default. |
| Without a daemon | Everything works as it does today. The daemon is opt-in until a later, separate decision to make it the default. |
| Stream encoding | Length-prefixed Protobuf that reuses the `verlet.v1` messages from the [recording schema](../crates/verlet-recording/recording.proto). |

## Two protocols, two owners

`verlet.inspect.v1` addresses tabs, charts, cursors, formulas, captures and
parameter edit IDs. All of that is desktop view state, so the
[inspection server](../crates/verlet-inspect/src/server.rs) stays in the
desktop. `verlet desktop …`, `verlet mcp` and the `desktop_*` tools keep
their requests, replies and limits.

The daemon speaks a new protocol, `verlet.session.v1`. It addresses
sessions, capabilities and bindings. It has no share IDs, charts or tabs.

```text
CLI / MCP ── verlet.inspect.v1 ──▶ desktop (tabs, charts, sharing switch)
                                      │
CLI ───────── verlet.session.v1 ──┐   │ verlet.session.v1
browser ───── same, WebSocket ────┼───┘
                                  ▼
                               verletd ── Runtime ── probe, mock, later firmware transport
```

## Access and the sharing switch

Today, with sharing off, no other process can read a tab or write a
parameter through the desktop. A daemon that listed every session to every
same-user process would remove that guarantee. The design keeps it with an
access level on each attachment.

| Access | Who can list and open it | Who uses it |
| --- | --- | --- |
| `private` | Only connections that present the session's token | The desktop, by default |
| `user` | Any process of the same user | `verlet attach`, and a desktop session the user publishes later |

- Attach returns a random 128-bit token with the session ID. A private
  session is absent from `sessions` for other connections. Opening it
  without the token returns `unknown_session`.
- Another client that tries to attach the same probe gets `probe_busy`.
  That reveals only that the interface is in use, as a failed USB open does
  today.
- The sharing switch still starts off, still covers every tab of one
  desktop instance, and still gates only the inspection endpoint. Turning
  it on does not change a session's access. Turning it off revokes share
  IDs, captures and remote edit IDs as documented in
  [desktop IPC](desktop-ipc.md#share-the-desktop).
- Publishing a desktop session with `user` access is a new, separate and
  explicit action. It is not part of the first slices.
- Clients still cannot write raw memory. A daemon client that attaches a
  probe can declare memory reads, as the CLI can today. Writes go only
  through a declared write handler.

On Unix, both ends reuse the inspection checks for directory ownership,
mode 0700 and peer UID. Windows uses the inspection pipe's logon SID
restrictions. The token expresses consent between cooperating programs.
A hostile process running as the same user is outside this trust model.

## Ownership and lifetime

| Object | Owner | Ends when |
| --- | --- | --- |
| Daemon instance | The first client that starts it | No sessions, jobs or connections remain for 10 seconds |
| Attachment | The daemon's `Runtime` | The administrator detaches, the administrator's connection ends without `keep`, the device is lost or the daemon exits |
| Open handle, watch, journal reader | One client connection | That connection ends or the client drops it |
| Recording job (later) | The daemon | Stop request, count or file limit, source error, session close |

**Attach creates. Open shares.** That rule from the runtime carries over.

- The attaching connection is the administrator. It can add probe signals
  and detach. An ordinary open handle never prolongs the attachment.
- `verlet attach` creates a persistent `user` session with `keep`. After
  the administrator disconnects, any same-user CLI can explicitly detach
  that session. The first slice disallows `keep` on private attachments.
- The desktop holds one administrative connection per attachment until
  its last dependent tab and recording close. Closing one of several tabs
  on the same session drops only that tab's handles.
- A session ID on the wire is the daemon instance UUID plus the runtime's
  attachment number. After a daemon restart, an old ID returns
  `unknown_session`. This supplies the instance identity that
  [runtime](runtime.md#discovery-and-identity) asks for.

### Disconnects

| Event | Daemon | Clients |
| --- | --- | --- |
| A reader's connection ends | Drops its watches and journal readers. Cancels its requests that have not dispatched. | Other clients keep sampling. The last watch on a subscription stops its source, as today. |
| The administrator's connection ends | Detaches unless `keep` is set or a detached recording job holds the session | Readers drain buffered events, then receive `disconnected` |
| A client stalls | Stops draining that client's watches when its send queue is full | That reader alone gets a `buffer_overrun` gap from the core cursor |
| The device is lost | Session closes and its ID retires, as in the runtime | Every watch ends with one terminal error. Reconnect with a new attach. |
| The daemon exits or crashes | The operating system releases the probe | Every watch ends with `disconnected`. A dispatched write without a reply is `outcome_unknown`. No client reattaches automatically. |

While the daemon stays up, it finishes dispatched writes and records
their outcomes even after the client disconnects. The [failure model](failures.md)
rules out automatic retries and rollback.

The core history holds 64 entries per subscription, about 64 ms at 1 kHz.
Bound each client queue. Keep control replies and cancellation independent
of stream backpressure. Measure scheduler jitter and gaps before increasing
buffer sizes.

## Protocol and transport

- **Local transport.** A Unix socket named `daemon` in `/tmp/verlet-<uid>`,
  and a named pipe with the logon SID access list on Windows. Inspection
  discovery lists only UUID file names, so it ignores this socket.
- **Connection.** Persistent and multiplexed. The client numbers its
  requests. The daemon sends replies and stream frames tagged with the
  watch they belong to.
- **Hello.** Both sides send the protocol version. The daemon adds its
  instance UUID and build version. On a mismatch the client reports the
  running daemon's version and leaves the process alone.
- **Start on demand.** `verlet attach` starts the service when it finds no
  listener, then retries for five seconds. It runs its own binary as
  `verlet daemon`, so the client and the service always have the same
  build. `verletd` is the same service as a standalone binary. A lock file
  beside the socket decides between two starters and lets a new daemon
  remove a stale socket. The loser exits with status 0.
- **Frames.** Stream declarations, samples, gaps and write events reuse
  `Declaration`, `Value`, `Gap` and `Event` from `verlet.v1`. A live stream,
  a file and a browser stream then share one typed encoding with exact
  integer widths. Control requests are new messages in a second schema.
- **Catalog.** `verlet-core` has no serialized form of a catalog today. The
  protocol needs one message for capabilities, operations, bindings,
  descriptors, roles and limits. Derive it from the `Descriptor` message.
- **Probe layout.** The client sends memory declarations. The daemon
  validates them again with `ProbeLayout`. ELF parsing and symbol browsing
  stay in the client.

### Client API

The client mirrors core methods including
`Client::sessions` and `open`, `Session::discovery`, `probe_diagnostics`, `read`, `read_many`,
`watch_with`, `write`, `write_checked`, `invoke` and `write_journal`,
`Watch::poll` and `recv_timeout`. Events use the core types `WatchEvent`
and `WriteEvent`. An error is the stable code and the message of the core
error that the daemon saw, because the core error type has no public
constructor. Keep I/O behind one small byte-frame transport so a WebSocket
can replace the socket.

For SWD sessions, `Session::probe_diagnostics` returns the owning daemon’s
[driver and acquisition counters](probe-rs.md#probe-diagnostics). The request
uses an open handle and observes all active sources on that session. It
creates no watches and does not change any reader’s cursor.

## Writes, parameters and the journal

The write reservation already spans every handle of a session. In the
daemon it spans every client. A CLI write and a desktop edit on the same
capability then get `write_busy` instead of racing, which separate
processes cannot offer today.

- `write_checked` runs the fresh read, baseline comparison, dispatch and
  readback in the daemon. The [outcome table](parameter-tuning.md#what-can-be-edited)
  is unchanged.
- `write_checked_if` takes a closure that the desktop uses to recheck
  sharing just before dispatch. A closure cannot cross a socket. Replace it
  with a **permit** scoped to the desktop connection and sharing interval.
  The client names it in each gated write and can revoke it. The daemon checks the permit inside the
  existing pre-dispatch check.
- When sharing turns off, the desktop revokes the permit for remote edits
  and waits for the reply before it shows sharing as off. A write that
  dispatched first still finishes, and the desktop reports its outcome
  locally. That is the rule in force today.
- Edit IDs, baselines, the 128-edit store and the two-minute expiry stay in
  the desktop. They bind an edit to a tab and a sharing interval.
- Each client gets its own journal reader with the same 256-write bound and
  `Missed` report. A daemon recording reads the journal in process, so it
  records writes from every client.

## What stays in the desktop

- Tabs, layout, docking, themes and workspace files.
- Display history, decimation, freeze, cursors, measurement and analysis.
- Formulas, States, the rig view, trials and the pinned reference.
- The single-shot trigger, its capture window and the frozen result.
- ELF loading and the symbol browser.
- The sharing switch, the inspection server, share IDs and captures.
- Parameter drafts and edit IDs.
- The reader thread. It drains remote watches into the same histories.
- An in-process `Runtime` for the mock demo, tests and use without a daemon.

Opening a workspace still attaches nothing. Attachment consent stays a
desktop decision and never enters a shared file.

## First slice

Two CLI processes share one acquisition through `verletd`. This is the
"connect a separate CLI process" step of the
[first milestone](architecture.md#first-milestone). It touches no desktop
file.

1. Add `crates/verlet-daemon` with a library and the `verletd` binary. The
   library holds the protocol, the server and the client. The server hosts
   one `Runtime` and runs one drain thread per connection, like the
   desktop [reader](../crates/verlet-desktop/src/reader.rs).
2. Implement `hello`, `sessions`, `attach` for the mock and for SWD,
   `detach`, `open`, `catalog`, `read`, `read_many`, `watch` and
   `unwatch`. Include access levels, tokens and `keep`.
3. Add `verlet attach`, `verlet detach` and `verlet sessions` to the CLI.
   Add `--session <id>` to `read` and `watch`. Without that flag both
   commands keep their in-process runtime and current output.
4. Test the server and client over an in-memory pipe with the mock.

```sh
verlet --mock attach                      # prints a session ID, starts verletd
verlet watch motor.state --session <id>   # terminal B
verlet watch motor.state --session <id>   # terminal C, same subscription
verlet detach <id>
```

### Acceptance checks

- Two clients at the same rate cause one source subscription. Count the
  mock handler calls.
- Killing one client leaves the other running with no gap.
- A stalled client gets its own `buffer_overrun` gap. The other does not.
- Losing the administrator detaches the session unless `keep` is set.
- A private session is not listed and cannot be opened without its token.
- An ID from an earlier daemon instance returns `unknown_session`.
- The JSON Lines output of `watch --session` matches the in-process output
  for the same mock schedule.

Defer writes, journal access, recording, adding probe signals, desktop
changes, MCP and network listeners.

### As built

The schema is [`session.proto`](../crates/verlet-daemon/session.proto),
package `verlet.session.v1`. Each message is a little-endian `u32` length
and a Protobuf body. A request is at most 1 MiB and a reply or stream
message at most 4 MiB.

| Limit | Value | When it is reached |
| --- | --- | --- |
| Connections | 64 | The daemon closes the new connection. |
| Requests in flight per connection | 8 | The request fails with `busy`. |
| Open sessions per connection | 64 | `open` fails with `busy`. |
| Watches per connection | 64 | `watch` fails with `busy`. |
| Stream messages queued per connection | 32 | The drain thread stops taking frames. The core cursor of that reader falls behind and reports a `buffer_overrun` gap. |
| Frames queued per watch in the client | 1024 | The client drops the newest frames and reports one `buffer_overrun` gap. |
| Idle exit | 10 s | The daemon exits when it has no session, no connection and no attach in progress. |

The client reserves one queue slot for each open handle and watch before
requesting it. Drop uses that slot to send the release without waiting.
The daemon processes releases in order even when all request workers are busy.
A full client queue rejects new work with `busy`. A panicking request worker
returns `internal_error`. An unrecognized request returns `unsupported_request`
and identifies the daemon build.

Replies go ahead of stream messages on a connection, so a full stream
queue cannot delay a reply. No queue grows without a bound.

- A session ID is the daemon instance UUID, a hyphen and the attachment
  number. `verlet attach` creates a `user` session with `keep`, because the
  command exits as soon as it has printed the ID.
- `VERLET_DAEMON_ENDPOINT` names another socket in the same directory. The
  tests use it so they never meet the daemon of the user.
- `verlet attach` takes the mock or an exact SWD layout. ELF options stay
  with the in-process commands until the daemon can add probe signals.
  Rust clients can attach a resolved guarded layout. Its scalar type and
  tag conditions travel together in `GuardedScalar`. The ordinary type
  field stays empty so older daemons reject the declaration.
- `Server::use_fake_probes`, behind the `mock` feature, serves SWD
  attachments from the simulated core of probe-rs. The tests use it. No
  test opens USB.
- The Windows named-pipe endpoint has not run on Windows yet.

## Later steps

Each step ships alone. The desktop moves only at step 4.

| Step | Adds | Unblocks |
| --- | --- | --- |
| 1 | First slice | Shared CLI sessions, persistent attach |
| 2 | `write`, `write_checked`, permits, `invoke`, journal readers, `add_probe_signals` | CLI parameter writes against a daemon session |
| 3 | Start, stop and query recording jobs with `verlet record --session`. | Captures that outlive a client |
| 4 | Desktop setting **Use the Verlet service**, off by default | Desktop and CLI on one probe |
| 5 | Loopback WebSocket listener, off by default | Browser client |
| 6 | Indexed replay served by the daemon, daemon triggers | Web replay, unattended captures |

Step 3 must precede step 4. The desktop records with `Capture::subscribe`
on an in-process `Session`, which a remote session cannot provide. With
the service on, **Record** starts a daemon job linked to the desktop's
connection. A job that outlives the desktop is a later explicit choice.

Step 4 moves attachment, watch draining, recording and checked writes
behind the client API. Test that a slow connection cannot block the UI
thread. Keep probe discovery and connection consent explicit.

## Path to the web

1. **Same frames over WebSocket.** `verletd --web` listens on 127.0.0.1
   only. It is off by default. Any web page can reach a loopback port, so
   the listener requires a pairing token that the daemon prints or the
   desktop shows, and it rejects origins outside an allow list. Limit each
   pairing to selected sessions and allow only
   `sessions`, `open`, `catalog` and `watch`. Web writes would need a
   separate grant.
2. **Web client.** The browser UI uses the client API over the WebSocket
   transport. It keeps its own display history, as the desktop does.
3. **ELF in the browser.** The page parses the ELF and sends declarations.
   The core ELF reader passes
   `cargo check -p verlet-core --features elf --target wasm32-unknown-unknown`
   on stable Rust. Running a real ELF through the browser remains untested.
4. **Recordings.** The daemon serves event ranges from files in one
   configured directory. A browser never names an arbitrary path.
5. **No daemon.** [WebUSB](architecture.md#later-targets) needs the runtime
   compiled into the page with a WebUSB driver for the firmware transport.
   The client API stays the same with a local backend. This depends on the
   firmware transport and is the last step.

Remote hosts, DNS-SD and authenticated network connections stay out of
scope here.

## Where pending features fit

### Disk-backed replay

Build it in `verlet-recording` as an indexed reader that loads chunks on
demand. It has no dependency on the daemon. The desktop and `verlet replay`
keep opening local files in process, with no device discovery and no write
path. The daemon exposes that reader only for clients that cannot read a
file, which means the browser. Once the daemon writes recordings, it can
also serve the file in progress, which gives a live tab history beyond its
10-second window.

### Trigger commands

Today's trigger freezes a tab, so arming and reading it from the CLI or
MCP are view commands. Add them to `verlet.inspect.v1` behind the sharing
switch, next to `freeze` and `cursors`. They need no daemon.

A later daemon job can keep a pre-trigger ring per watch, run the
detector and write the window to MCAP with no desktop open. The
[detector](../crates/verlet-desktop/src/trigger.rs) holds no clock, buffer
or view state, so it can move to a shared crate. It uses the desktop's
history types today and needs that dependency removed first.

### Firmware transport

The transport is a driver and a provider under the session owner in
`verlet-core`. The daemon hosts it without protocol changes. Attach names a
connection kind, and USB or serial join SWD there. The daemon is what lets
one open port serve several clients.

The firmware [exchange](firmware-sdk.md#carry-requests-over-your-own-transport)
returns a revision and a tick. When the host connects to it, the journal
gains a target application time. The wire carries journal entries as
`verlet.v1.Event`, so new fields reach clients and files together.

## Compatibility

- `verlet.inspect.v1`, the MCP tool list and their limits do not change.
- The MCAP profile stays `verlet.v1`.
- CLI commands without `--session` behave as they do today.
- A probe held by an in-process desktop is busy to the daemon, and the
  reverse. The error names the holder where the platform reports it.
- `Session::id()` keeps its in-process form. The daemon's wire ID is a
  separate type.
- A client and daemon with different protocol versions refuse to talk and
  say why.

## Open questions

1. **Packaging.** The CLI starts the service from its own binary, and
   `verletd` exists for a supervisor. The desktop bundle must be able to
   start the daemon without the CLI installed. Decide whether it ships
   `verletd` or gets a hidden mode of its own.
2. **Default.** Whether the desktop ever uses the daemon by default, and
   what it does when the daemon fails to start.
3. **Detached recordings.** Whether **Record** in the desktop may outlive
   the desktop, and where the user then sees and stops the job.
4. **Publishing a desktop session.** Whether `user` access needs its own
   control, or whether direct session access for other clients is not
   wanted at all while the inspection path exists.
5. **Schema crate.** The `verlet.v1` messages live in `verlet-recording`
   with the MCAP and Zstandard dependencies. A WebAssembly client needs
   them without those. Split a small wire crate at step 5, or earlier.
6. **Remote reader buffer.** Size and memory budget of the per-reader
   buffer for socket clients, from measurements at 1 kHz.
7. **Daemon idle exit.** Ten seconds is a guess. A `keep` session holds
   the daemon and the probe until someone detaches it.
8. **MCP session tools.** Whether agents get `session_*` tools on daemon
   sessions, and under which consent, or stay with `desktop_*` only.
