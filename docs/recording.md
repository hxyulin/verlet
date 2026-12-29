# MCAP recording and playback

## Capture

```sh
cargo run --features mock -- --mock record motor.state --binding telemetry --rate 100 --count 500 -o motor.mcap
cargo run --features mock -- --mock record motor.state --select speed --rate 50 -o speed.mcap --json
```

The second command runs until Ctrl-C. Record one selection with `--select`,
or pass several capability IDs to record whole values. All IDs on a command
share the requested rate and binding constraints. The default is 10 Hz.
`--count` limits each stream separately. A gap counts as one event.
`--json` reports the file, stream count, delivered samples and number of
missing observations after the recorder closes.

Use the same hardware options as [watch](guide.md#read-and-watch-a-board)
to record declared memory or an ELF selection. The CLI checks each request
against the layout before attachment and saves the memory or ELF origin.
The file can contain addresses, paths and firmware identity. Review it before
sharing it.

A recorder owns an independent watch for each request. The session shares
compatible acquisitions with [other readers](subscriptions.md). One thread
reads the watches and a second one compresses and writes the file. Up to
64 MiB can wait between them, so a disk that stalls for a few seconds loses no
samples. If that queue fills, the recorder overruns its own cursor. The next
event then records the missing count and reason. While a recording runs, its
sample count can be ahead of the file. A crash loses what still waits.
On Stop or a source failure, the recorder drains observations already published
to the remaining watches, up to their individual count limits. A busy source
cannot extend the cutoff. Each reader can still report an overrun if new
samples displace that history before the recorder reads it.
The display's history length, frame rate and downsampling have no effect on
the file. The [desktop](desktop.md#record-and-replay) records its active
scalar selections. Choose the whole parent on the CLI to retain every field.

## Record on a trigger

Run a foreground recording until a field crosses a threshold.

```sh
verlet --mock record motor.state --rate 100 --trigger motor.state.speed \
  --level 10 --hysteresis 0.5 --before-ms 5000 --after-ms 2000 -o speed.mcap
verlet replay speed.mcap --instant --jsonl
```

Use a recorded capability ID followed by an optional field or array path.
The path must identify one stream and one scalar.
With `--select`, give the full path including the selection.
For a rising edge the example needs a sample at or below 9.5.
The first later sample at or above 10 fires.
Use `--falling` to reverse both comparisons.
The default hysteresis is zero.
Omit both `--level` and `--hysteresis` for a bool.
A signal already past the level must clear first.

Both windows default to 1,000 ms.
Choose up to 30,000 ms before and 60,000 ms after.
At least one window must be positive.
The recorder allows another 500 ms on each side for delivery delay.
It uses receipt time across streams and preserves each source clock.
The recorder rejects rates that could exceed two million events.
The history and disk queue share 32 MiB.
The oldest complete events leave first.

The command reserves a new file when it arms.
Ctrl-C before the trigger removes the reservation.
Ctrl-C after the trigger finishes the file early.
A stream failure while armed saves the remaining history with cause `stream_lost`.
The command still reports the failure.
A crossing after a gap has cause `level_after_gap` if the signal had cleared.
Ordinary crossings have cause `level`.
Use a new file for each capture.
`--trigger` conflicts with `--count` and `--session`.
Foreground serial triggers own the port in the CLI process.

`replay --jsonl` prints one `trigger` line after the stream headers.
Its stream number matches the one-based replay IDs.
The Protobuf stream index starts at zero.
`sequence` finds the firing sample in this file.
`previous_us` and `time_us` bound the crossing on its source clock.
A lost stream has no crossing fields.
`history_us` measures the retained history.
`history_limited` reports eviction due to the memory limit.
Recovery keeps the trigger with the complete chunks.
See [triggered recording](triggered-capture.md) for the format and proposed extensions.

## Record a CAN observer

[CAN observers](can.md#frames-recorded-by-firmware) use a separate MCAP per
reader. To keep recording after the CLI exits, start a job on an attached
session. Stop it with the job ID from the start reply.

```sh
verlet can chassis.can --session "$session" --background -o chassis.mcap --json
verlet recordings --session "$session"
job=...  # Use the job ID printed above
verlet recordings --session "$session" --stop "$job" --json
```

The daemon starts at the oldest retained event and follows the observer
with its own cursor. The job reports one stream. `samples` counts frames.
`missing` adds lost frames reported by the observer reader and expired host
events. The file keeps the two kinds of loss separate. Firmware counters
such as FIFO loss reports stay in the pages. An idle bus adds nothing to
the file.

The CAN page of a service session also records through such a job. In VS Code
the job goes on while the view is closed. On the desktop it ends with the app.

Without `--background`, the CLI writes the returned pages itself.
Use `--follow` for a foreground capture until Ctrl-C.

The `/verlet/observer/can` channel uses `verlet.v1.ObserverRecord`. A
declaration identifies the observer, peripheral, slot count and payload
budget. It omits RAM addresses. Pages preserve counters, partial payloads,
unknown flags, firmware restarts and loss reports. A finish record carries
any capture error. Rust readers use `Recording::any_from_reader` and
`Recording::observer`. Bus adapter recordings keep their separate format.

## Record a shared session

With `--session`, `record` starts a background job on the daemon. It returns
once the daemon creates the file and writes the stream declarations. The
command can exit while the daemon continues capturing. A second terminal can
inspect or stop the same job.

```sh
# With the mock feature enabled
session=$(verlet --mock attach)
verlet record motor.state --select speed --session "$session" --rate 100 -o speed.mcap --json
verlet recordings --session "$session"
job=...  # Use the job ID printed above
verlet recordings --session "$session" --status "$job" --json
verlet recordings --session "$session" --stop "$job" --json
verlet replay speed.mcap --instant --jsonl --count 5
verlet detach "$session"
```

On a board, use the session ID and capabilities from
[`verlet attach`](guide.md#share-a-session-between-cli-processes). The CLI
resolves the output path against its own working directory. The daemon
accepts absolute UTF-8 paths up to 4096 bytes and never replaces a file.
If the start reply is lost, list jobs and check the path before retrying.

`--count` still limits each stream separately. Otherwise stop a job with
`--stop`, which waits for the writer to finish. Repeating a stop returns
the same result while the daemon retains it. Detaching the session or
shutting down the daemon also finalizes active files. A job has the same
access as its attachment. A private session requires its
token on another connection. The daemon stops jobs when the administrator
of a nonpersistent attachment disconnects.

### Check that a recording advances

```sh
verlet status --job "$job" --wait data --json   # until the first sample
verlet status --job "$job" --wait end --timeout-ms 60000 --json
verlet status --json                            # all shared sessions and recordings
```

`verlet status` only reads. It returns an object with `daemon_running`,
`sessions` and `recordings`. Each recording has the fields of
`recordings --json` and these:

| Field | Meaning |
| --- | --- |
| `session_state` | `running`, `closing`, or `ended` for a session that is gone. The other fields then hold the last known result. |
| `last_sample_age_ms` | Time since the sample count last grew. Absent samples give `null`. |
| `elapsed_ms` | Time from the start to now, or to the end |
| `ended_age_ms` | Time since the writer ended, or `null` |
| `stop_reason` | Why a complete recording ended: `requested`, `count`, `detached`, `client_gone` or `shutdown`. A failed one has `error` instead. |

A `running` state alone does not show progress. Compare `last_sample_age_ms`
with the sample period. It covers all streams together, so one silent stream
beside an active one does not show. A CAN recording on an idle bus has an old
last sample too.

A wait gives up after 10 seconds unless you pass `--timeout-ms`. It still prints
the status, then fails with `timeout`. It fails with `no_data` if the recording
ends without a sample, and with the recording's own error if it fails.

The service keeps a result after the session ends. An idle service stays up for
ten minutes if a recording ended without a `--stop`. After a restart the result is
gone and `--job` returns `unknown_recording`. Open the MCAP then to check for a
terminal error. Recordings of a private session show only to clients that hold
its token. A forced daemon exit can leave
the file without a footer. Use [Recover copy](#recover-an-interrupted-recording)
or `verlet recover` to save its complete checkpoints to a new file.

On a service tab, desktop **Record** uses `Session::record_connected`.
This writer also stops when its client connection closes, including on
a persistent CLI session. Other jobs continue. A local desktop tab still
records directly.

`recordings --json` returns an array in start order. Start, status and stop
return a single object. Each includes the session and job IDs, absolute
file path, stream count, decimal-string sample and missing totals and a
`state` of `running`, `complete` or `failed`. Check that state before replay.
A failed job also has `error.code` and `error.message`. The same
[recording limits](#limits-and-failure-handling) apply to all writers. A limit or source
failure can leave a playable file with a terminal diagnostic.

The daemon allows eight simultaneous writers and up to 64 streams per job.
It retains 64 job entries across sessions, evicting the oldest finished
entry first. Files remain in place. In Rust, use the daemon session's
`start_recording`, `recordings`, `recording` and `stop_recording` methods.

## Recorded writes

A capture records ordinary and [checked](parameter-tuning.md#what-can-be-edited)
writes from every handle of its session. A write must start after the capture
subscribes and finish by the time the recorder takes its last batch. The
recorder does not wait for pending writes. A conflict or an unchanged value
sends nothing and leaves no record.

Each record holds the capability, write binding, descriptor and the complete
value that was sent. The outcome is `acknowledged`, `rejected` or `unknown`.
`unknown` means no definitive reply arrived, so the value may be active.
A checked write includes the fresh value that matched the baseline. An
acknowledgement also includes the readback or its failure code. The recorder
makes no reads of its own.

`dispatched_us` and `received_us` are host times. They mark when the session
handed the value to the write binding and when the reply returned. Both use
the session clock that schedules polls. With a probe that is the clock of
host-timestamped streams. A mock has one simulated clock. `received_us` is
absent if the session closed first. A write binding has no target clock, so
the file never states when the target applied a value. Do not place a write
on a control tick from these times. Only a target that reports its own
application time could support that, and no current binding does.

Each reader keeps its newest 256 writes. A recorder that falls further
behind records one `missed_writes` entry with the exact count, then the
writes that remain. Sequence numbers start at zero for each reader and count
completed writes, including the missed range.

## Recorded core captures

A capture also keeps each fault read, register capture and backtrace that a
client requests through its session. A session publishes a capture once, after
the read succeeds. The recorder never requests one, so recording does not halt
or poll the core. A capture finished before the recorder subscribes is not in
the file.

| Request | Recorded |
| --- | --- |
| Fault status | The raw status words. Replay decodes the active exception and the causes from them |
| Core registers | R0 to R12, SP, LR, PC, the special registers, the fault status and whether Verlet halted the core, with the length of the halt |
| Backtrace | The same state, with symbolized frames, the reason the trace ended and how many ELF bytes matched the flash |

**The file never holds raw stack contents.** The format has no field for them,
so a backtrace cannot be unwound again with another ELF. Registers can still
hold sensitive values, and frames can hold source paths. Review a file before
sharing it.

`started_us` and `finished_us` bracket the reads on the session clock, like
the times of a [write](#recorded-writes). `finished_us` is absent if the
session closed first. Compare them with sample timestamps only on a stream
that uses the same clock.

Each reader keeps its newest 32 captures. A recorder that falls further behind
records one entry with the exact number of missed captures. Captures have
their own sequence, apart from writes. A trace holds up to 128 frames and 512
functions, with 512 bytes per name or path. A cut trace is marked `clipped`.

CLI replay includes captures alongside samples and parameter changes.
Use `verlet replay run.mcap --diagnostics --instant --jsonl` for just the
captures. Each `diagnostic` line includes its sequence, recorder offset
`elapsed_us`, session times and a `report` in the same format as
`inspect --json`. A `missed_diagnostics` line gives the number lost.
Simulated captures retain the `"mock": true` marker. Replay needs neither
the original ELF nor a connection to the board.

During desktop replay, **Core** shows the captures under the charts. The panel
follows the playhead. Select a capture to move the charts to the time when the
recorder received it.

## Summarize signal streams

Wait for the writer to finish the MCAP footer.
Check your job with `verlet status --job "$job" --wait end --json`.
To finish your own job early, run `verlet recordings --session "$session" --stop "$job"`.
Only [recover a copy](#recover-an-interrupted-recording) after an interrupted writer exits.

```sh
verlet replay motor.mcap --summary
verlet replay motor.mcap --summary --json
```

The JSON object lists `streams` in declaration order.
Each stream reports its first and last sample times on its source clock.
Values from different signals are not a simultaneous snapshot.
The measured rate is `(samples - 1) / seconds between first and last samples`.
It includes time lost to gaps. A zero or absent span gives a null rate.
`missing` counts lost samples. Each gap code lists both gap events and lost samples.
Times in microseconds, missing counts and 64-bit unsigned extrema use decimal strings.
Check `failure` for a terminal error whose loss cannot be counted.

`fields` uses `value` for a scalar, dotted names for record members and
indices such as `[0]` for array elements. Variable arrays include observed indices.
Each numeric field reports its unit, minimum, maximum, mean and population
standard deviation. NaN and infinities count toward `non_finite` and the stream
sample count. Only finite values enter the statistics.
Statistics are null when no finite value exists.
Means and standard deviations use double precision.

For a short live sample without a file, use
`verlet --mock sample sim.counter sim.speed --rate 50 --count 10`.
See [script examples](guide.md#use-the-cli-from-a-script) for missing IDs and read result shapes.

## Playback

```sh
cargo run -- replay motor.mcap --speed 0.5 --from-ms 250 --count 20
cargo run -- replay motor.mcap --instant --jsonl
cargo run -p verlet-desktop -- motor.mcap
```

Playback accepts completed Verlet v1 MCAP files. Other MCAP producers can
use different message types. The reader rejects unrecognized channels.
Opening a recording does no device discovery, live reads, writes or calls.

The CLI follows the host timeline at 1× by default. `--speed` accepts 0.01
through 100. `--instant` skips pacing. `--count` limits events across all
streams. The JSON Lines output starts with a schema, stream and clock for
each channel. Stream and schema IDs start at one and belong to this file.
Each sample or gap preserves the original `sequence` and `time_us`.
`elapsed_us` is the recorder offset. All three are decimal strings.
A final `failure` record reports a recorded source error. Successfully
replaying that diagnostic still counts as successful playback.

Replay prints [recorded writes](#recorded-writes) in file order, between the
stream events the recorder received around them. File order is receipt
order. Compare `dispatched_us` with source timestamps on the same clock to
order a write against samples. `--count` counts stream events only.

```json
{"kind":"write","sequence":"0","elapsed_us":"20412","capability":"motor.config","binding":"mock","type":1,"types":["f32",{"fields":[{"name":"kp","type":0},{"name":"ki","type":0}],"record":"MotorConfig"}],"value":{"ki":10.0,"kp":1.8},"dispatched_us":"20000","received_us":"20000","outcome":"acknowledged","checked":{"before":{"clock":"target","time_us":"20000","value":{"ki":10.0,"kp":0.5}},"readback":{"clock":"target","time_us":"20000","value":{"ki":10.0,"kp":1.8}}}}
{"kind":"missed_writes","sequence":"1","count":"10","elapsed_us":"20980"}
```

`type` indexes the record's own `types` table, in the form of a stream's
schema. `rejected` and `unknown` writes add a `reason`. A failed readback replaces
`readback` with `readback_failure`, holding a `code` and `message`.
`received_us` is `null` when absent. Replay only prints these records. The
command takes no target options and has no session, so it cannot send one.

## Replay a joint motion with missing samples

The [joints example](../crates/verlet-recording/examples/joints.rs) records six
seconds of simulated motion at 50 Hz. Use a new output path for each run.

```sh
cargo run -p verlet-recording --example joints -- joints.mcap
cargo run -p verlet-desktop -- joints.mcap
```

Each `rig.pose` sample contains a mode code and two joint angles in degrees.
The rig starts at rest (0), extends (1) from 1 to 3 seconds, holds (2) at
90° yaw and −45° pitch, then returns (3). At 2 seconds on the target clock
the angles are 45° and −22.5°. A dropout hides all three fields from 3.8
seconds until the first new sample at 4.2 seconds. The recording cannot
tell you exactly when the return began.

## Rust API

The [recording crate](../crates/verlet-recording/src/lib.rs) depends on
`verlet-core`. The core has no MCAP or Protobuf dependency. Pass a session
from an active runtime and a fresh destination path.

```rust
use std::{num::NonZeroU64, path::Path};
use verlet_core::{Session, WatchOptions};
use verlet_recording::{Capture, Error, Recording, Request};

fn record_motor(session: &Session, file: &Path) -> Result<Recording, Error> {
    let request = Request {
        id: "motor.state".parse()?,
        selection: vec![],
        options: WatchOptions::new(100).binding("telemetry".parse()?),
        origin_json: None,
    };
    let capture = Capture::subscribe(session, [request])?;
    capture.write(file, NonZeroU64::new(500), || false)?;
    let recording = Recording::open(file)?;
    for event in recording.seek(250_000) {
        let stream = &recording.streams()[event.stream];
        println!("{} {:?}", stream.id, event.observation);
    }
    Ok(recording)
}
```

`write` blocks. Run it on a worker and supply a stop predicate for an
interactive capture. `seek` returns the slice starting at the first event
at or after a host offset in microseconds. It never synthesizes a value.

`Recording::changes` returns the recorded writes and loss reports as plain
data. Each has the recorder offset, its journal sequence and `position`, the
number of stream events written before it. The crate has no function that
applies one. `Session::write_journal` in the core gives any other client the
same bounded view of a live session's writes.

`Recording::diagnostics` returns the [core captures](#recorded-core-captures)
in the same way. The types are in `verlet_core::diagnostic`, which needs no
probe feature and builds for WebAssembly. Code that reads a core through a
session calls `Session::publish_diagnostic` once per request. Any client can
follow a live session's captures with `Session::diagnostics`.

### Passive CAN capture

Run the [virtual CAN example](../crates/verlet-recording/examples/virtual_can.rs)
with a new file name. It records four frames one millisecond apart, reopens
the file and prints the signed motor speeds from 1200 to −600 rpm.

```sh
cargo run -p verlet-recording --example virtual_can -- bench.mcap
```

Use `BusCapture::new` with one bus declaration, optional signal descriptions
and a frame cursor. `BusCapture::write` saves the raw frames, bus errors,
state changes and loss reports. The [virtual bus tests](../crates/verlet-recording/tests/can.rs)
show how to replay the same file with a different signal description.

Use `Recording::open_buses` for a CAN file and `Recording::buses` to access
the channels. The writer currently records one bus per file. The reader
also accepts files with both bus and watch channels. `Recording::open`,
the CLI and the viewers still require a watch stream.

### Task traces

A file can hold one task trace: the scheduler events of a target and its
task labels, from the [`verlet-trace`](task-timeline.md) crate.

Try a trace without hardware. The synthetic `control` task misses its
3 ms deadline four times. Each miss coincides with a longer `sensor`
poll. One lost event interrupts a `telemetry` poll.

```sh
cargo run -p verlet-recording --example tasks -- demo.mcap
cargo run -p verlet-desktop -- demo.mcap
```

Use [`verlet trace`](guide.md#capture-an-embassy-task-trace) with a serial
port or an existing session. Add `--json` for the final file name and
counts of events, labels and lost events. A label can appear more than
once for a task. Count unique task lifetimes from the timeline.

```sh
verlet trace --session "$session" --duration-ms 5000 -o tasks.mcap --json
verlet replay tasks.mcap --instant --jsonl
```

The first JSON line names the target. Each later line carries a task
label, a scheduler event or a terminal failure. `elapsed_us` is the
recorder time of that batch. `time_us` is the target time of an event.
`--from-ms` seeks on the recorder clock and `--count` counts events,
including loss reports. Labels do not consume the count.

```rust
use verlet_recording::{Recording, TraceWriter};

let mut writer = TraceWriter::create("tasks.mcap", "bench")?;
writer.task(info)?;    // a verlet_trace::TaskInfo
writer.event(event)?;  // a verlet_trace::Event, in observation order
writer.flush()?;       // after each read from the target
writer.finish()?;

let recording = Recording::open_trace("tasks.mcap")?;
let trace = recording.trace().expect("a trace");
let timeline = trace.timeline();
```

`TraceWriter` collects records into batches of up to 512 and writes each
batch with the host time of the write. `flush` writes a partial batch.
`finish` completes the file. If a read fails during capture, the CLI calls
`finish_with_failure` to preserve the prefix and the failure diagnostic.
Dropping the writer without either call leaves an incomplete file.

`Trace::records` returns every event and label exactly as written.
`Trace::seek` returns the records from the first batch written at or after
a host offset. `Trace::timeline` runs the
[reducer](task-timeline.md#reducer) over all records. The writer records
one trace per file. The reader also accepts a file with a trace next to
watch and bus channels. For mixed files, use `replay --tasks` to choose
the scheduler events and plain `replay` for watches and writes.

## File contract

The MCAP profile is `verlet.v1`. Each subscription gets a channel and the
embedded [Protobuf schema](../crates/verlet-wire/recording.proto).
The build uses a Rust compiler for the schema. No system protoc is required.
The writer uses Zstandard chunks with indexes and checksums.

1. A start frame declares the target, capability ID, display path, selection,
   provider, binding, rate, acquisition method, clock, descriptor and optional
   origin. The descriptor carries integer widths, units, bounds, ordered
   record members and array lengths.
2. Each sample or gap carries a 64-bit sequence and source timestamp. The
   payload stores floats as binary32. Composite children follow declaration
   order. Gaps cover explicit ranges of missing observations. A gap following
   a [slow poll](subscriptions.md#bounded-delivery) can share its timestamp.
   Replay accepts ties in sequence order and rejects decreasing timestamps.
3. A finish frame closes each channel. A terminal source error ends the
   capture and records the diagnostic on the affected channel. The CLI
   reports failure after finalizing the file.

Session events use one more channel, `/verlet/events`, with the
`verlet.v1.Event` message from the same schema file. The recorder creates
the channel with the first event. The events channel has no start or finish frame. Its
metadata names the target.
A triggered recording puts one `Trigger` on this channel before the first observation.
Each stream and journal starts at sequence zero in the retained window.
The alpha.2 reader counts the trigger as one unrecognized event.

The reader validates every known event as strictly as a stream frame. It
rejects an unknown outcome, a break in the sequence, a receipt before
dispatch, a value that fails its descriptor and a readback that contradicts
the outcome. It also rejects a core capture with reversed times, an unknown
code or a trace over the bounds. An event body or capture kind that this
version does not know is skipped and counted. `replay` reports the count as an `unrecognized` record. This
allowance applies to the events channel alone. An unknown schema or topic
anywhere else still fails the whole file.

Builds before the events channel reject a file that contains one, with
`invalid Verlet protobuf`. Later builds without core captures still open a
file that contains them and count each one as unrecognized.

Each [CAN channel](can.md#stage-1-status) uses `/verlet/can/<bus>` and
`verlet.v1.CanBatch`. A declaration stores the bus settings, the signal
descriptions and their hashes. Event batches follow, then a finish message.
Bus events share the file's event and byte limits with watches and writes.

A task trace uses `/verlet/trace` and `verlet.v1.TraceBatch`, at most once
per file. A declaration names the target. Record batches follow, then a
finish message. A record is an event or a task label. The file stores
event times as the target reported them and does not require them to
increase. The reader rejects an unknown event kind, a name over 256 bytes
and a batch with no records or more than 4,096. Trace records share the
file's event and byte limits with watches, writes and bus events.

Builds before the trace channel reject a file that contains one. Files
without a trace read as before.

MCAP log time starts at Unix time and advances with a monotonic host clock.
It marks when the recorder consumes an event. Scheduling and disk stalls
can delay receipt. Publish time equals log time because the source clock has
no guaranteed epoch mapping. Use source timestamps for control-loop timing.
Compare different clock domains only with an independent synchronization
measurement.

## Limits and failure handling

The first reader checks the file and builds an in-memory index before
playback. A capture supports 1,024 streams, 2 million events, 128 MiB of
uncompressed declaration and event payloads, and 4 MiB per frame. Decoded
objects and indexes take additional memory. At 1 kHz on two channels, the
event limit allows about 16 minutes 40 seconds without gaps.

Recorded writes and core captures count against the same event, byte and
frame limits. If one of them does not fit, the first stream carries the
`recording_limit` diagnostic.

A trace record that does not fit makes `TraceWriter::event` return the
limit error. `finish` then completes the file with the `recording_limit`
diagnostic on the trace. A scheduler emits about four events per task
poll, so 1,000 polls per second fill the event limit in about 8 minutes.

When an event would exceed a limit, the recorder finishes the playable
prefix and reports `recording_limit`. Invalid declarations fail before
file creation. An existing destination is never overwritten. A disk error
or forced kill can leave an incomplete file. The reader rejects incomplete
or corrupt files.

## Recover an interrupted recording

Stop the writer first. Open the incomplete file in the desktop and choose
**Recover copy…**, or use a new file name in the terminal.

```sh
verlet recover run.mcap -o recovered.mcap
verlet replay recovered.mcap --instant --count 5
```

For ordinary watch recordings the writer flushes the declarations and the first events.
A triggered recording flushes a checkpoint after writing the history and trigger.
Both writers flush new data about every two seconds.
Recovery reads complete chunks
and checks their checksums. It drops the unfinished tail and marks streams
that lacked an end record with `recording_interrupted`. It checks the rebuilt
file with the regular player before saving it. Neither original nor existing
output files are replaced. With `--json`, `events` counts sample and gap
events together. A recovered file can still have missing samples.

This handles interrupted watch recordings, including their writes and
diagnostics. It cannot repair a corrupt complete chunk, a recording with
no complete events, a CAN-only file or a task trace. Checkpoints flush to
the OS. Power loss can discard data that has not reached disk. The normal
file limits still apply.
