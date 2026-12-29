# Session daemon

`verletd` owns a single [runtime](runtime.md) for multiple local clients.
The [CLI and Rust client](guide.md#share-a-session-between-cli-processes)
can share a probe, add signals, watch, tune parameters and start background
[MCAP recordings](recording.md#record-a-shared-session). The daemon also
supports declared procedures and independent write journals.

For a [serial runtime attachment](guide.md#connect-over-serial), the daemon owns
the port and the firmware lease. Open the same session ID for reads,
watches and recording jobs. The board advertises its own read-only catalog.

For a [raw serial console](guide.md#read-a-raw-serial-console), use
`Attach::SerialConsole`. The daemon opens the port without a handshake and
retains 64 KiB. Call `Session::read_serial(0)`, then pass the returned
offset plus the byte count on each subsequent call. An empty chunk means
the reader has caught up. A jump in offset means older bytes expired.

The [desktop](desktop.md#share-a-probe-with-the-cli) can join CLI sessions
or create private service attachments. Direct SWD connections still use an
in-process runtime. Agents can inspect a session with [read-only MCP
tools](serve.md#mcp-session-tools). The [local viewer](serve.md) can watch the same session.

## Decisions

| Question | Decision |
| --- | --- |
| What the daemon hosts | One `Runtime`, unchanged. Scheduling, sharing, history, gaps, the write reservation and the write journal stay in `verlet-core`. |
| What crosses the socket | Attach, open, catalog, read, watch, write, journal, console reads, CAN observer reads and recording jobs. |
| Desktop sharing | **Share all tabs with local apps** keeps its meaning and stays in the desktop. A session that the desktop attaches is private to it by default. |
| Without a daemon | Local SWD and offline replay work independently. The CLI and desktop start the daemon for serial connections. The CLI uses the daemon for RTT. The desktop can read RTT directly or through the daemon. |
| Stream encoding | Length-prefixed Protobuf that reuses the `verlet.v1` messages from the [recording schema](../crates/verlet-wire/recording.proto). |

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
                                      │ service tabs
CLI / MCP ─── verlet.session.v1 ───────┤
                                      ▼
                                   verletd ── Runtime ── probe or mock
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
- A client that attaches a probe declares its memory reads. Writes go only
  through a declared write handler.
- A `RamEdit` attachment declares scalars that its clients write straight to
  RAM. It must be private. A connection that opened
  the session can add more. A `user` session refuses them. An
  older daemon refuses this target.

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
| Recording job | The daemon | Stop request, count or file limit, source error, session close |

**Attach creates. Open shares.** That rule from the runtime carries over.

- The attaching connection is the administrator. The session ends with it
  unless `keep` is set. Another connection that opens the session with its
  token can also detach it, reset the core and flash. Any holder of an open
  handle can add read-only signals, use exposed operations and manage
  recordings for that attachment. An open handle never prolongs it.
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
| A reader's connection ends | Drops its watches and journal readers. Revokes permits and cancels checked edits still awaiting the dispatch check. | Other clients keep sampling. The last watch on a subscription stops its source, as today. |
| The administrator's connection ends | Stops jobs and detaches unless `keep` is set | Readers drain buffered events, then receive `disconnected` |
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

### Check the previous daemon

Run `verlet doctor --json` after a connection closes.
When available, `previous_daemon` gives the last instance UUID, build version,
last request name and exit reason.
Compare the UUID with the prefix of the lost session ID.
The last request may belong to another client.
It does not establish what caused the exit.

The daemon records `idle` when the idle timer expires.
It records `requested` when it receives a shutdown request.
An abrupt exit leaves `unknown`.
The daemon keeps only the current and previous records beside the local
inspection registry.
It omits request arguments.
A missing or unwritable log does not prevent the daemon from running.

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
  `verlet daemon`. The desktop can start its own executable with
  `--daemon`. Both reuse an existing service when one is running. `verletd` is the same service as a standalone binary. A lock file
  beside the socket decides between two starters and lets a new daemon
  remove a stale socket. The loser exits with status 0.
- **Frames.** Stream declarations, samples, gaps and write events reuse
  `Declaration`, `Value`, `Gap` and `Event` from `verlet.v1`. A live stream,
  a file and a browser stream then share one typed encoding with exact
  integer widths. Control requests are new messages in a second schema.
- **Catalog.** Each open handle sees an immutable snapshot. The client
  fetches the capabilities, operations, bindings and descriptors in bounded
  pages. Reopen to see new declarations after a successful batch addition.
- **[Session map](session-map.md#ownership-and-refresh).** A handle combines
  this catalog with observations from the status reply. Refreshing status
  can reveal a busy trace reader or a validated RTT channel without
  requesting samples or fetching the catalog again.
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

`Client::probes` and `Client::serial_ports` list what is connected to the
daemon's host, for a client on another machine or without device access. A
listed name is what an attachment takes. Listing opens no probe and no port, so
a listed device can be in use. A serial port also carries the product name and
serial number of its USB device. macOS ports appear once, as `/dev/cu.*`. The
browser gateway rejects both requests.

For serial runtime sessions, `Session::status()?.link` returns the device limits,
reported identity and host and device counters. Reading the cached status
sends no traffic to the board. See the [serial commands](guide.md#connect-over-serial).

`Session::trace()` reserves one task reader on a serial runtime attachment.
`Trace::read()` fetches a bounded batch of `verlet_recording::TraceRecord`
values. An empty batch means there was no data or no room in the current
link budget. After an empty reply the client gives the board 5 to 100 ms
to refill its budget. Reads during that interval return an empty batch
locally. A loss event counts overwritten entries or missing replies.
A read can consume entries even if its reply is lost. End the capture
on a read error.

The daemon grants `OpenTrace` to one client at a time. A second reader
gets `busy`. Dropping the reader or disconnecting releases the reservation
after any in-flight `ReadTrace` finishes. A slow client holds no unbounded
queue in the daemon. Signal watches remain independent. The read-only
browser gateway excludes both requests because they consume the trace.

For SWD sessions, `Session::probe_diagnostics` returns the owning daemon’s
[driver and acquisition counters](probe-rs.md#probe-diagnostics). The request
uses an open handle and observes all active sources on that session. It
creates no watches and does not change any reader’s cursor.

### Editor helper

`verlet host --stdio` connects the views of an editor extension to the
daemon. One process serves a window. It starts a daemon if none runs and
exits when its stdin closes.

Each frame on stdin and stdout is a little-endian `u32` length, a `u32` view
number, one byte for the kind and the payload. The length counts everything
after itself.

| Kind | Name | Payload |
| --- | --- | --- |
| 0 | Open | Empty. Starts a view. Do not reuse its number. |
| 1 | Message | One session message without its own length prefix, `Hello` and `Welcome` included. |
| 2 | Acknowledge | How many messages the view has processed, as a `u64`. |
| 3 | Close | Empty from the extension. From the helper, a JSON object with `code` and `message`. |
| 4 | Share | As Open, but this view answers `verlet desktop` and MCP requests, without counts. |

- Each view has its own daemon connection. The helper sends a view at most 32
  messages or 4 MiB past its last count. A view that stops reading gets gaps
  and delays no other view.
- The helper attaches, detaches and lists sessions on a connection of its own.
  A session therefore outlives the view that attached it. It ends with the
  helper unless it was attached with `keep`.
- The helper keeps the tokens of the private sessions it attached. Every view of
  the window can list and open them. Other processes cannot.
- The helper adds the token when a view opens a session of its window. The view
  can then flash and reset the board, after the user confirms.
- A Message of a sharing view is a `u32` request number and one line of the
  [desktop protocol](desktop-ipc.md). Close stops sharing.
- A frame that breaks this format ends the helper with an error on stderr.

`verlet host --build` runs one [firmware build](firmware-builds.md) or project
discovery. It reads the job as a line of JSON from stdin and prints the result
as a line of JSON. Closing stdin cancels it.

## Writes, parameters and the journal

All clients share the same core reservation per capability. A competing
edit gets `write_busy`. The daemon checks arguments against the operation
schema on the open handle. Input limits apply to the replacement. A current
observation outside the limits can still be used as a baseline.

- `Session::write_checked` compares the expected value, dispatches at most
  once and reads back the result. A conflict or unchanged value makes no
  journal entry. An acknowledgement and a failed verification remain distinct.
- `read_parameter` keeps a fresh baseline on the daemon. The returned
  snapshot exposes the exact value and any SDK slot revision, build ID,
  boot ID and generation. `write_parameter_if` checks that evidence on
  the original handle. Another handle cannot reuse the snapshot.
- `Client::write_permit` issues a connection-local gate for checked edits.
  Pass it to `write_checked_if` or `write_parameter_if`. The daemon checks
  it again after the fresh read, immediately before dispatch. Revocation
  waits for the daemon to remove the permit. Dropping it queues a release.
  The desktop revokes outstanding inspection permits when sharing ends
  or the active share changes. This cannot stop an already dispatched
  write or restrict other clients with direct session access.
- `Session::write` and `invoke` require an exposed handler. The core
  rejects unconditional memory writes. The service exposes no raw store.
  Losing a reply after submitting a mutation reports `outcome_unknown`.
  Never retry automatically.
- `Session::write_journal` opens a cursor on future dispatches. Each poll
  takes one round trip. The core keeps 256 entries per reader and reports
  exact loss counts. The recorder has its own reader. The live journal
  and replay share the same write evidence and failure codes.

## Recording jobs

A recording belongs to its attachment. The CLI uses persistent sessions,
so a capture continues after the command exits. A second authorized client
can list, inspect or stop the job. The daemon opens a new file.
Each writer reads through the same core as live readers on a dedicated
thread. Explicit stop, detach and orderly shutdown wait for finalization.
An administrator disconnect on a nonpersistent attachment requests a stop
and leaves the writer to finish. Jobs never keep an attachment alive.

Signal and [CAN observer jobs](recording.md#record-a-can-observer) share
the same limits and job list. Use `Session::start_can_recording` for a job
that survives its client. Use `Session::record_can_connected` to stop it
when the connection closes. Both have `_async` forms. The separate
`StartCanRecording` request lets older daemons reply `unsupported_request`.
The stdio helper forwards it. The browser gateway rejects it.

See [job states and limits](recording.md#record-a-shared-session).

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

The initial slice deferred writes, recording and desktop support to later steps.

### As built

The schema is [`session.proto`](../crates/verlet-wire/session.proto),
package `verlet.session.v1`. Each message is a little-endian `u32` length
and a Protobuf body. A request is at most 1 MiB and a reply or stream
message at most 4 MiB.

[`verlet-wire`](../crates/verlet-wire/src/lib.rs) holds both schemas, the
generated types and the conversions for targets, catalogs, readings, watch
events and journal entries. It depends on `verlet-core` and `prost` only
and builds for `wasm32-unknown-unknown`. `verlet_daemon::pb` and
`verlet_recording::wire` re-export it. Conversions that need the probe
driver stay in `verlet-daemon`.

[`verlet-client`](../crates/verlet-client/src/lib.rs) holds the client: calls,
watches, write permits and the message conversions. It opens no socket. The
owner of the byte stream drives its `Link`, so it also builds for
`wasm32-unknown-unknown`. `verlet-daemon` connects it to the local endpoint
with `connect` and re-exports its types. The live page of `verlet serve` drives
the same client over its WebSocket.

| Limit | Value | When it is reached |
| --- | --- | --- |
| Connections | 64 | The daemon closes the new connection. |
| Requests in flight per connection | 8 | The client holds further calls until a reply arrives. The daemon answers a ninth request with `busy`. |
| Open sessions per connection | 64 | `open` fails with `busy`. |
| Watches per connection | 64 | `watch` fails with `busy`. |
| Stream messages queued per connection | 32 | The drain thread stops taking frames. The core cursor of that reader falls behind and reports a `buffer_overrun` gap. |
| Frames queued per watch in the client | 1024 | The client drops the newest frames and reports one `buffer_overrun` gap. |
| Baselines, permits, journal readers and trace readers per connection | 256 combined | New requests return `busy` until a resource is released. |
| Recording jobs | 8 concurrent, 64 retained across sessions | A ninth writer gets `busy`. New jobs evict the oldest finished entry when full. |
| Idle exit | 10 s | The daemon exits when it has no session, no connection and no attach in progress. |

The client reserves one queue slot for each open handle, watch and operation resource before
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
- `verlet attach` takes a mock, an exact SWD layout or resolved firmware
  SDK declarations. The CLI parses the ELF. The daemon validates chip
  access, storage, operation schemas and identity before publishing.
  [STM32 associations](stm32.md#validation-boundary) travel with the
  declarations and return with the catalog. The daemon checks them again
  against the attached chip. A bad one becomes a problem in the catalog and
  never fails the attach. An older daemon drops them.
  Rust clients can attach a resolved guarded layout. Its scalar type and
  tag conditions travel together in `GuardedScalar`. The ordinary type
  field stays empty so older daemons reject the declaration.
- Pass [CAN observers](can.md#frames-recorded-by-firmware) from the ELF
  in `Swd::can`. The Rust client requests the layouts on the first catalog
  page. `Session::read_can_stats` reads the counters without advancing a
  cursor. For frames, start `Session::read_can` with `None` and continue with
  `Some(batch.next())`. Each client has its own cursor into the probe
  worker's shared history. The browser gateway excludes the layouts and
  blocks both operations.
- `Client::attach_rtt` adds a control block address to an SWD attachment.
  Its separate wire target prevents older daemons from silently ignoring
  the request. The desktop uses the session map to offer the console
  on an enabled session. `SessionStatus::rtt_address` identifies the block.
  Call `Session::read_rtt(channel, cursor)` starting at zero,
  then advance to `chunk.offset + chunk.bytes.len() as u64`. An empty
  chunk means the reader is caught up. An offset above the request marks
  expired history. The probe worker retains 64 KiB per active up channel
  for at most 32 channels. Readers own their cursors. Only a tail request
  drains target RAM. The browser gateway rejects this operation.
- `Server::use_fake_probes`, behind the `mock` feature, serves SWD
  attachments from the simulated core of probe-rs. The tests use it. No
  test opens USB.
- The Windows named-pipe endpoint has not run on Windows yet.

## Later steps

Steps 1 through 5 are implemented.

| Step | Adds | Unblocks |
| --- | --- | --- |
| 1 | First slice | Shared CLI sessions, persistent attach |
| 2 | `write`, `write_checked`, permits, `invoke`, journal readers, `add_probe_signals` | CLI parameter writes against a daemon session |
| 3 | Start, stop and query recording jobs with `verlet record --session`. | Captures that outlive a client |
| 4 | Desktop setting **Use the Verlet service**, off by default | Desktop and CLI on one probe |
| 5 | [Session MCP and an opt-in CLI web gateway](serve.md) | Agents and live browsers without the desktop |
| 6 | Indexed replay served by the daemon, daemon triggers | Web replay, unattended captures |

Desktop **Record** uses `Session::record_connected` on a service tab.
A dropped client stops only its linked writers on a kept attachment.
The desktop polls cached status every 250 ms on a separate thread. It
keeps parameter snapshots on their original handles when adding signals.

## Path to the web

The [`verlet serve`](serve.md) process owns the HTTP and WebSocket
listener. It connects to one session over local IPC. An external proxy can
forward HTTPS and WebSocket upgrades. The daemon keeps its local socket or pipe.
The [existing browser](web.md) replays files offline.

Later options include the following.

1. **ELF in the browser.** The page parses the ELF and sends declarations.
   The core ELF reader passes
   `cargo check -p verlet-core --features elf --target wasm32-unknown-unknown`
   on stable Rust. Running a real ELF through the browser remains untested.
2. **Recordings.** The daemon serves event ranges from files in one
   configured directory. A browser never names an arbitrary path.
3. **No daemon.** [WebUSB](architecture.md#later-targets) needs the runtime
   compiled into the page with a WebUSB driver for the firmware transport.
   The client API stays the same with a local backend. This depends on the
   firmware transport and is the last step.

Direct network connections to the daemon and DNS-SD stay out of scope.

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

The [triggered recording proposal](triggered-capture.md) uses one bounded
queue per job to save the window to MCAP with no desktop open. The
[detector](../crates/verlet-desktop/src/trigger.rs) holds no clock, buffer
or view state, so it can move to a shared crate. It uses the desktop's
history types today and needs that dependency removed first.

### Firmware transport

The [serial driver](runtime.md) lives under the session owner in
`verlet-core`. An attach request names the target, host port and baud
rate. The selected interface determines whether readers share a runtime
catalog and watches or a raw console history.

The firmware [exchange](firmware-sdk.md#carry-requests-over-your-own-transport)
returns a revision and a tick. When the host connects to it, the journal
gains a target application time. The wire carries journal entries as
`verlet.v1.Event`, so new fields reach clients and files together.

## Compatibility

- `verlet.inspect.v1`, the desktop MCP tool list and their limits do not change.
- The MCAP profile stays `verlet.v1`.
- CLI commands without `--session` behave as they do today.
- A probe held by an in-process desktop is busy to the daemon, and the
  reverse. The error names the holder where the platform reports it.
- `Session::id()` keeps its in-process form. The daemon's wire ID is a
  separate type.
- A client and daemon with different protocol versions refuse to talk and
  say why.

## Open questions

1. **Default.** Whether the desktop ever uses the daemon by default, and
   what it does when the daemon fails to start.
2. **Detached recordings.** Whether **Record** in the desktop may outlive
   the desktop, and where the user then sees and stops the job.
3. **Publishing a desktop session.** Whether `user` access needs its own
   control, or whether direct session access for other clients is not
   wanted at all while the inspection path exists.
4. **Remote reader buffer.** Size and memory budget of the per-reader
   buffer for socket clients, from measurements at 1 kHz.
5. **Daemon idle exit.** Ten seconds is a guess. A `keep` session holds
   the daemon and the probe until someone detaches it.
