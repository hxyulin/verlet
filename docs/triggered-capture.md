# Triggered recording

**Slice 1 ships in the foreground.** See [Record on a trigger](recording.md#record-on-a-trigger).
The daemon, desktop, context, agent and task extensions in slices 2 to 6 are proposals.
The job examples below describe those proposals unless marked as foreground.

A triggered recording waits for a fault, then saves the seconds before and
after it to one MCAP file. It runs in the process that owns the recording, so
the desktop can be closed.

## What ships today

| Feature | Today | Missing for fault capture |
| --- | --- | --- |
| [Foreground recorder](recording.md#record-on-a-trigger) | One edge saves a bounded MCAP window | Shared sessions and background jobs |
| [Chart trigger](charts.md#capture-on-a-trigger) | One threshold edge per live tab. Freezes up to 10 s of display history. | Writes no file, needs the desktop, covers one clock |
| [Recording job](recording.md#record-a-shared-session) | The daemon writes an MCAP and outlives the client | Keeps everything from the start, or nothing |
| [Recorded writes](recording.md#recorded-writes) | Every write during the recording, with outcome and readback | Values set before the recording |
| [Core captures](recording.md#recorded-core-captures) | Fault, register and backtrace reads that a client requests during the recording | No automatic fault read on a trigger |
| [Task trace](recording.md#task-traces) | Separate file, serial runtime sessions only | No writer puts tasks and signals in one file |
| [Recovery](recording.md#recover-an-interrupted-recording) | Rebuilds interrupted watch recordings | Refuses a file that contains a task trace |
| [Session MCP](desktop-ipc.md#connect-an-assistant-to-a-daemon-session) | Read-only. Recording tools return `permission_denied`. | A recording grant |

The core keeps 64 events per subscription, about 64 ms at 1 kHz. The history
before the trigger therefore needs its own buffer.

## Proposed shared-session example

The firmware samples phase current at 20 kHz and latches
`motor.state.overcurrent` when it trips. Verlet records `motor.state`, which
also holds current, speed, position, temperature and command, at 1 kHz.

```sh
verlet record motor.state --session "$session" --rate 1000 \
  --trigger motor.state.overcurrent \
  --before-ms 5000 --after-ms 2000 -o overcurrent.mcap --json
```

**Trigger on the latched flag when the firmware has one.** Verlet samples at
1 kHz at most and misses a shorter current spike. Without a flag, use
`--trigger motor.state.current --level 30 --hysteresis 2`.

| Time from trigger | What happens | In the file |
| --- | --- | --- |
| Arm | The job reserves the file name and starts its watches | Nothing |
| −3.1 s | An agent raises `motor.config.kp` from 0.5 to 1.8 | The write, its outcome and its readback |
| −1.2 s | The probe misses 12 polls | A `late_poll` gap with count 12 |
| 0 | The first sample with the flag set arrives | The trigger record and that sample |
| 0 to +2 s | Samples go to disk as they arrive | The rest of the window |
| +2.5 s | The writer closes the file | A finish record per stream |

Each stream holds 7,001 sample slots in the 7 s window, counting both ends.
The file can hold up to 500 ms more on each side.

If the overcurrent browns out the board at +0.3 s, the streams end there. The
file keeps the 5 s before, the 0.3 s after and the `disconnected` diagnostic.

## Behavior

### What fires

A job watches for a rising or falling edge on one recorded scalar field.
It fires once. To capture again, arm a new job with a new file name.

The [chart trigger's rules](charts.md#what-fires-the-trigger) apply, including
exact integers, hysteresis and fixed bool levels. Two cases differ, because a
missed fault costs more here than an extra file.

| Case | Chart trigger | Triggered recording |
| --- | --- | --- |
| The signal was clear, then a gap, then past the level | Does not fire | Fires with cause `level_after_gap` |
| A recorded stream fails while armed | Disarms | Saves the history with cause `stream_lost` |

A signal already past the level when armed cannot fire until it clears. The
status says so with `waiting_to_clear`.

### What the file holds

- **Before.** Keep events received during the requested history plus
  an extra 500 ms before it. The margin covers delivery delay.
- **After.** Everything received until **After** plus 500 ms has passed.
  A silent stream cannot hold the file open.
- **Writes and core captures** from any client of the session, under the
  same rule.
- **One trigger record**, placed before the first event.

The window follows receipt time because the recorder has one receipt clock for
all streams. Source times stay untouched. Viewers use them to draw the exact
window.

Before arming, the job accepts 0 to 30,000 ms before and 0 to 60,000 ms after,
with a sum above zero. It rejects a request whose rates could exceed the file's
2 million events.

### Gaps and missing history

Gaps keep their position, count and reason. The trigger record also reports
how much history survived.

- `history_us` is the history actually held. It is shorter than **Before** if
  the fault came soon after arming.
- `history_limited` means the memory limit cut the history.

A reader never needs to guess whether missing data means "quiet" or "lost".

### Timebase

| Data | SWD session | Serial runtime session |
| --- | --- | --- |
| Samples, trigger time | Host clock, at the end of the transfer | Target clock |
| Parameter writes, core captures | Session clock, the same host clock | Session clock, not comparable with samples |
| Task events | Not available | Target clock, shared with samples |

- The trigger time is the source time of the sample that fired. The record also
  holds the previous sample's time. The crossing lies between the two.
- On a serial session, a viewer orders a write against samples by receipt
  only. It must not draw the write at a target time.
- Verlet never estimates an offset between the clocks.

### Parameters (proposal)

Writes inside the window need no new mechanism. The open question after a fault
is usually which gains were active, and those may be hours old.

`--param motor.config` names up to 32 readable capabilities. The job reads each
one once when it arms. A later acknowledged write replaces that value when it
leaves the history. The trigger record stores the result with its time and its
origin, `read` or `write`. A write with an unknown outcome marks the value
`uncertain`.

These are the **last values Verlet knew**. Firmware that changes its own
parameters needs a watch on them instead.

### Faults (proposal)

A motor fault and a CPU fault are separate events. The flag above covers the
first. Investigate the second with a separate read.

- `--read-faults` makes one [fault status read](debug-inspection.md#faults)
  when the trigger fires. It never halts the core. It needs an SWD session,
  and arming fails without one. This is the only read that a recording makes
  because of a trigger.
- **A trigger never halts the core.** Registers and backtraces need a halt,
  which can stop the control loop while peripherals keep running. They
  stay explicit commands.
- Fault status bits can persist. Label them "read after the trigger".

### Task events (proposal)

`--tasks` adds the task trace of a serial runtime session. The job holds the
session's single trace reader from arming to the end, so the desktop **Tasks**
panel reports `trace_busy`. Arming fails if another reader holds it or the
firmware has no profiler. The history keeps the label of each live task even
after its label record leaves the window.

### Reset, disconnect and stop for daemon jobs (proposal)

| Event | While armed | After the trigger |
| --- | --- | --- |
| Board resets, serial or SDK identity | The session ends. Saves with `stream_lost`. | Closes the file early with the stream's error |
| Board resets, SWD without identity | Not detected. Values jump and sampling continues. | Same |
| Probe or cable lost | Saves with `stream_lost` | Closes the file early |
| **Stop**, detach or daemon shutdown | Disarms and removes the reserved file | Closes the file with what arrived |
| Desktop that armed the job disconnects | Disarms, as **Record** stops today | Closes the file with what arrived |
| CLI that armed the job exits | Stays armed | Continues |
| Daemon killed | History is lost. An empty file remains. | [Recover](recording.md#recover-an-interrupted-recording) from the last checkpoint |
| Disk full | Not detected | Fails with `io_error` |

With an SDK identity, the check runs every 500 ms. The file cannot state the
exact reset time. An armed job counts as a recording, so Verlet's own reset and
flash commands refuse to run until it stops.

On a failure use the ordinary recorder's bounded drain. Save what the other
streams already delivered without waiting for another sample.

## User experience

### CLI

Foreground `verlet record` accepts the first four rows.
It rejects `--trigger` with `--session` or `--count`.
Foreground serial triggers use a local runtime.
`verlet replay --jsonl` prints one `trigger` line before the first event.
Shared sessions and the last two rows are proposals.

| Option | Meaning |
| --- | --- |
| `--trigger PATH` | A recorded capability ID plus an optional field path. Required for the others. A path that fits two recorded capabilities is an error. |
| `--level N`, `--hysteresis N` | Omit both for a bool |
| `--falling` | Rising is the default |
| `--before-ms N`, `--after-ms N` | Default 1,000 each |
| `--param ID` | Repeatable. See [Parameters](#parameters-proposal). |
| `--read-faults`, `--tasks` | See [Faults](#faults-proposal) and [Task events](#task-events-proposal) |

### Daemon status (proposal)

`verlet recordings` lists armed jobs beside running ones. `--stop` disarms.
`state` keeps its three values, so existing scripts still wait for `complete`.
A new `trigger` object carries the detail.

```json
{"session":"…","job":"…","file":"/runs/overcurrent.mcap","state":"running","streams":1,"samples":"0","missing":"0","trigger":{"phase":"armed","history_ms":3200,"before_ms":5000,"waiting_to_clear":false}}
```

`phase` is `armed`, `fired` or `disarmed`. The file is worth opening only after
`fired`. A disarmed job reports `failed` with code `not_triggered`, so no script
tries to replay a missing file. After `stream_lost` the state is `failed` with
the stream's code, the phase is `fired` and the file replays.

### Desktop (proposal)

Extend the existing **Trigger…** popover with one checkbox, **Save to file**.

Leave it unchecked to freeze the chart as usual. With it checked, **Arm**
opens the save dialog. The job records every running watch on both clocks,
as **Record** does. The charts keep moving.

The existing trigger strip shows the progress.

| Strip | Actions |
| --- | --- |
| `Armed · 3.2 of 5 s` | Stop |
| `Recording · 1.4 s left` | Stop |
| `Saved overcurrent.mcap` | Open, Rearm |
| `Saved · board disconnected` | Open |

**Open** starts the replay at the trigger with the full window in view. A
vertical marker shows the trigger, and a band shows the interval since the
previous sample if it was a gap. **Core** and **Tasks** keep their panels.

### Agents (proposal)

| Path | Proposed change |
| --- | --- |
| Desktop MCP | `desktop_prepare` with kind `trigger` gains `save_as`, a suggested name. The user still confirms and picks the file. |
| Session MCP | `verlet mcp --session <id> --record-dir <dir>` enables the reserved `session_record_start`, `session_recordings` and `session_record_stop` |

`session_record_start` accepts a file name without a path. The adapter creates
files only in that directory and never replaces one. The grant includes no
parameter writes, halts, `--read-faults` or `--tasks`. Without the option the
tools keep returning `permission_denied`.

## Privacy and authority for shared sessions (proposal)

- Anyone who may record a session today may arm a job on it. A private session
  still needs its token.
- **Arming keeps sampling with no client connected.** That uses probe or link
  bandwidth until the job fires or stops. `recordings` shows it to every client
  of the session.
- History before the trigger stays in memory. Disarming discards it and writes
  nothing.
- The file includes writes made by every client of the session. It can also
  hold addresses, ELF paths and firmware identity, as any recording can.
- The [browser gateway](serve.md#browser-gateway) keeps its allow-list and
  rejects the new request.
- Verlet uploads nothing. An agent may forward what it reads to its provider.

## Architecture

### One queue inside the recorder

`Capture` in `verlet-recording` already drains watches, writes and core
captures in one loop. The queue sits between that loop and the file.

```text
watches ─┐
writes  ─┼─ receive ─▶ detector ─▶ queue ─▶ MCAP writer
captures ┘                         │
                      armed: drop from the front
                      fired: write from the front
```

1. Each entry holds its receipt time, channel, sequence and encoded message.
   Receipt order is file order.
2. While armed, the loop drops entries older than **Before** plus 500 ms, or
   the oldest entries beyond the memory limit.
3. On firing the reader hands the queue to the existing writer thread.
   The reader continues polling while the writer rebases sequences and writes history.
   The two threads share one 32 MiB allowance.
4. If the disk stalls and the queue fills, the loop stops draining. The core
   then reports a `buffer_overrun` gap, as it does today.
5. After the history is written, the writer flushes a checkpoint. A daemon
   crash after that point keeps the history.

The job reserves its file at arm time with the existing create-new rule, so a
taken name or a bad path fails before the fault. The MCAP starts at the first
retained event. Otherwise replay would begin with hours of waiting.

### Choices

| Choice | Alternative | Reason |
| --- | --- | --- |
| Host memory queue | Ring in firmware | Works with every target and adds no firmware RAM. A firmware ring could later catch events above 1 kHz. |
| Extend `Capture` | New capture service | Shares subscription, limits, format and job control |
| Queue of encoded messages | Decoded values | Exact byte accounting, and firing does no encoding work |
| Separate from the chart trigger | One shared capture | The chart reads display history, which stops with the desktop |
| One condition, one shot | Expressions, repeat, rotation | The example needs neither. Re-arming is one command. |
| No halt on trigger | Automatic backtrace | A halt with the motor powered is a safety decision |

`verlet-recording` owns `Edge`, `Bound`, `Detector` and `Scalar`. The
desktop trigger and [tuning experiments](tuning-experiments.md) already use the
detector and keep its behavior. `verlet-ui` re-exports `Scalar`. The rule for
gaps is one constructor argument.

### File format

The profile stays `verlet.v1`. The events channel accepts this additional body.

```proto
message Trigger {
  string cause = 1;            // level, level_after_gap or stream_lost
  uint32 stream = 2;           // declaration order, from zero
  repeated Selector selection = 3;
  string slope = 4;
  string level = 5;            // text as entered, parsed exactly
  string hysteresis = 6;
  optional uint64 sequence = 7;     // of the sample that fired, in this file
  optional uint64 time_us = 8;      // source clock of that stream
  optional uint64 previous_us = 9;
  uint64 before_us = 10;       // requested
  uint64 after_us = 11;
  uint64 history_us = 12;      // held when it fired
  bool history_limited = 13;
}
```

A `stream_lost` record omits fields 7 to 9.
Slice 4 proposes a repeated `KnownValue` at field 14.

- Current readers skip and count an unknown event body. A triggered file
  without tasks therefore opens in `0.1.0-alpha.2` as an ordinary recording.
- The reader requires each stream, the writes and the core captures to start at
  sequence zero. The writer subtracts the sequence of the first retained entry.
  Entries leave the queue whole, so gap counts stay correct.
- Task events use the existing trace channel, which the reader already accepts
  beside watches. [Recovery](recording.md#recover-an-interrupted-recording)
  must learn to keep that channel before `--tasks` ships.

### API

```rust
pub struct Trigger<'a> {
    pub stream: usize,
    pub selection: Vec<Selector>,
    pub edge: Edge<'a>,
    pub before: Duration,
    pub after: Duration,
}

impl Capture {
    pub fn write_triggered(
        self,
        path: impl AsRef<Path>,
        trigger: Trigger<'_>,
        progress: impl FnMut(Progress) -> Control,
    ) -> Result<Stats, Error>;
}

impl Recording {
    pub fn trigger(&self) -> Option<&RecordedTrigger>;
}
```

### Daemon API (proposal)

The daemon gains one request, `StartTriggeredRecording`, which holds a
`StartRecording`, the trigger and whether the job is linked to the connection.
It must be a separate request. An older daemon would ignore a new field in
`StartRecording` and start an ordinary recording. For a request it does not
know, it returns `unsupported_request`.

`RecordingJob` keeps `running`, `complete` and `failed` and gains an optional
trigger status. An older client then lists an armed job as running. Detach must
not report `not_triggered` as a failed file.

## Memory and size budgets

Charge each queue entry its encoded size plus 64 bytes for bookkeeping. The
limit is **32 MiB per job**. Eight jobs, the daemon's current maximum, can
reserve 256 MiB for queues alone. Decoder state, subscriptions and file
buffers use additional memory.

These are calculations from the Protobuf encoding, not measurements. Each row
covers 5.5 s of history.

| Load | Entry | Events | Memory |
| --- | --- | --- | --- |
| One `f32` at 1 kHz | 81 B | 5,500 | 0.45 MB |
| The six-field `motor.state` at 1 kHz | 117 B | 5,500 | 0.64 MB |
| 64 `f32` streams at 1 kHz | 81 B | 352,000 | 28.5 MB |

- The last row is the largest job the daemon accepts for scalars, and it fits.
  The same streams hold about 6.5 s in total, so a 10 s request reports
  `history_limited`.
- The post-trigger window reuses the queue and streams to disk.
- The file keeps today's limits of 2 million events and 128 MiB.
- Prefer one record over many scalars. Its fields share one entry and one
  sample instant.

## Assumptions

1. Delivery delay stays under the 500 ms margin. A 1 kHz reader that stalls for
   64 ms already loses samples visibly, so a longer delay shows up as a gap.
2. Fault investigation tolerates 1 ms resolution, or the firmware latches a
   flag.
3. One armed condition per job is enough for beta. A session can hold several
   jobs, and compatible watches share acquisition.
4. The user picks signals before the fault. Verlet adds none on its own.

## Implementation slices

Slice 1 ships today. Slices 2 to 6 are proposals.

| Slice | Contents |
| --- | --- |
| 1. Recorder (shipped) | Shared detector, queue, `write_triggered`, trigger record, `Recording::trigger`, foreground `verlet record --trigger`, `replay` output |
| 2. Daemon | Separate request, job phases, file reservation, `--session`, disarm on stop and detach |
| 3. Desktop | **Save to file**, strip states, replay marker, `save_as` for prepared triggers |
| 4. Context | `--param` and `--read-faults` |
| 5. Agents | `--record-dir` grant for session MCP |
| 6. Tasks | Trace history, labels, recovery of mixed files, `--tasks` |

Out of scope: repeated captures, expressions over several signals, automatic
halts, firmware rings, CAN frames in the same file and upload.

## Acceptance criteria

All checks run on the mock, a fake probe or a simulated serial target. None
needs hardware.

**Slice 1**

- A 1 kHz mock crosses the level at a known time T. With 5 s before and 2 s
  after, the file holds every sample with a source time from T−5 s through
  T+2 s, which is 7,001 samples, and no `buffer_overrun` gap.
- `Recording::trigger` returns the time, sequence and previous time of the
  sample that fired. The sequence finds that sample in the file.
- After an hour of simulated arming, replay starts within 5.5 s of the trigger,
  and all sequences start at zero. A gap at the edge of the history keeps its
  full count.
- Clear, gap, past the level fires once with `level_after_gap`. The chart
  trigger still does not fire on the same events, and its tests pass unchanged.
- A trigger 1 s after arming reports about 1 s in `history_us`.
- A payload that exceeds 32 MiB sets `history_limited`. The charged size never
  passes the limit.
- A write at −3 s and one at +1 s are in the file with their outcomes. A write
  at −10 s is not.
- An alpha.2 reader opens the file and reports one unrecognized event.
- A copy cut after the first checkpoint recovers with the full history and the
  trigger record.
- With a writer slowed to 200 ms per chunk, any loss appears as a gap.

**Slice 2**

- The arming CLI exits, a second client sees `armed`, the mock crosses and the
  file replays.
- Stop, detach and shutdown while armed leave no file, and detach succeeds.
  The same three after the trigger leave a file that replays.
- A disconnect while armed gives a file with `stream_lost` that holds the last
  sample each stream delivered.
- An existing file or a missing directory fails at arm time and leaves existing
  bytes unchanged.
- A daemon without the request returns `unsupported_request` and records
  nothing.
- Another connection cannot see or stop a job on a private session without its
  token.
- Reset and flash through Verlet are refused while a job is armed.

**Slice 3**

- An offscreen test arms from the trace menu, sees each strip state and opens
  the saved file with the trigger in view.
- The charts keep moving during a triggered recording.
- An agent's prepared request creates no job or file until the user confirms.

**Slices 4 to 6**

- A value read at arm time and changed at −10 s appears in the record as the
  changed value with origin `write`.
- The fake probe logs exactly one fault status read and no debug register write.
  A serial session rejects `--read-faults` at arm time.
- Session MCP without the grant returns `permission_denied`. With it, names that
  contain a separator, `..` or an existing file fail.
- A simulated serial target saves one file with signals and tasks on one clock.
  A task labelled before the window keeps its name. A cut copy recovers both.

Before calling the feature verified on hardware, measure gaps after the trigger
at 1 kHz over SWD and over serial, and the memory use of an armed job.

## Open questions

1. Should an armed job expire? This design keeps it until it is stopped, and
   shows it in `recordings`.
2. Is 32 MiB per job right for a small bench computer? Decide after measuring
   slice 1.
3. Should session MCP read back a bounded part of the saved file? Until then an
   agent needs a shell and `verlet replay --jsonl`.
