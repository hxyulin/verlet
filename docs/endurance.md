# Endurance check

The endurance check samples a mock target through a real `verletd` process
for a set time. It counts every lost sample and measures the daemon. Then it
kills the daemon and checks recovery. It opens no hardware and uses its own
endpoint, so it never meets a daemon you run.

## Run it

The short check takes about 15 seconds after the build. The regular tests
with the `mock` feature include it.

```sh
cargo test --locked -p verlet-cli --features mock --test endurance -- --nocapture
```

The long check is ignored by default and runs for 30 minutes.

```sh
VERLET_ENDURANCE_SECS=28800 VERLET_ENDURANCE_REPORT=/tmp/endurance.json \
  cargo test --release --locked -p verlet-cli --features mock --test endurance -- --ignored --nocapture
```

| Variable | Default | Meaning |
| --- | --- | --- |
| `VERLET_ENDURANCE_SECS` | 1800 | Sampling time, from 10 to 86,400 |
| `VERLET_ENDURANCE_CYCLE_SECS` | 10 | Length of one churn cycle and recording segment, from 2 to 600 |
| `VERLET_ENDURANCE_RATE` | 1000 | Requested rate in Hz, up to 1000. The rate and a tenth of it must divide 1,000,000. |
| `VERLET_ENDURANCE_LONG_STREAMS` | 1 | Streams in the long recording, up to 64. More streams reach the file limit sooner. |
| `VERLET_ENDURANCE_MAX_LOST` | 0 | Lost samples allowed for each steady reader, and for all recordings together |
| `VERLET_ENDURANCE_MAX_RSS_GROWTH_MIB` | 32 | Growth of daemon memory allowed after warm-up |
| `VERLET_ENDURANCE_REPORT` | none | File for the JSON report, which also goes to standard output |

A run ends at most three minutes and one cycle after its sampling time. A
watchdog kills the daemon then, which releases any blocked client.

Recordings go to the system temporary directory. Set `TMPDIR` to move them on
Linux or macOS. The check deletes each segment once it has replayed it. The
long recording grows to at most one [full file](recording.md#limits-and-failure-handling)
before the next one starts. A failed run keeps what is left and prints the path.

## What it does

These clients stay connected throughout.

- Two readers at the full rate and one at a tenth of it, each on its own
  connection.
- One connection that starts a watch and then never reads its socket.
- One long recording. When it reaches the file limit, the check replays it
  and starts another.

Each cycle adds these.

- One recording segment, replayed in full after it stops.
- One `verlet watch` process, killed while it streams.
- Eight connections that open together, read ten samples and disconnect.
- One reader that falls behind and then catches up.

After the last cycle the check waits for the daemon to settle, starts another
recording and kills the daemon. It recovers both open recordings with
`verlet recover`. It then starts a daemon on the same endpoint and attaches again.

The mock value equals its timestamp in milliseconds. Every reader and every
file must account for each sequence number once, on schedule and with the
right value.

## Failure codes

Any failure makes the test fail. The report lists each one under `failures`
with a code and a message.

| Code | Cause |
| --- | --- |
| `steady_reader_loss` | A steady reader lost more samples than allowed. |
| `recording_loss` | The recordings lost more samples than allowed. |
| `inconsistent_stream` | A steady reader saw a skipped or repeated sequence, a wrong time or a wrong value. |
| `reader_stalled` | A steady reader had no event for 5 seconds. |
| `lagging_reader` | A reader that fell behind got no `buffer_overrun` gap, or lost samples for another reason. |
| `stalled_connection` | The same for the connection that never reads. |
| `memory_growth` | Resident memory grew past the limit after the first quarter of the run. |
| `resource_leak` | Files or threads did not return to their level before the churn within 15 seconds. Twelve idle request threads are allowed. |
| `resources_unavailable` | Linux or macOS gave no process measurements. |
| `disconnect_code` | A client did not report `disconnected` after the crash. |
| `cli_disconnect` | `verlet watch` did not exit with status 1 and `disconnected` within 5 seconds. |
| `recovery` | A recovered file lacks `recording_interrupted`, or misses more than 4 seconds at its end. |
| `stale_session` | The new daemon accepted a session ID of the old one. |
| `daemon_exit` | The new daemon did not exit cleanly once idle. |
| `watchdog` | The run did not end in time. |
| `run_failed` | Another step failed, such as a segment that differs from its job's counts. |

## Read the report

- `steady_readers` has the samples, losses by reason and longest silence of
  each reader.
- `target_seconds_per_host_second` compares the mock clock with real time.
- `daemon` has memory, threads, open files and CPU time after each cycle.
  Windows reports no measurements, so the resource checks do not run there.
- `recovery` has the time to notice the crash, the restart time and the
  milliseconds missing at the end of each recovered file.

A test build without `--release` uses more CPU time. Compare runs of the same
kind. A slow leak needs a long run: divide the growth by the sampled time
before drawing conclusions from a short one.

## What a mock cannot show

The mock moves its own clock and waits for the host at each step. If the
host wakes late, target time slows down and no sample is late. A run at 1 kHz
can therefore deliver fewer than 1000 samples per second and never report
`late_poll`. The check covers delivery, recording and cleanup after the
samples exist. Acquisition timing, USB, probes, serial links and the desktop
need their own [bench tests](bench.md).
