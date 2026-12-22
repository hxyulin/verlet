# SWD read performance on DM-MC02

GitHub binaries and Git checkout builds use a [pinned probe-rs fork](probe-rs.md#driver-source).
Crates.io source builds use upstream 0.32.0. Both keep the memory interface open
and group adjacent reads in the [managed worker](runtime.md#probe-io).
The patched CMSIS-DAP driver can also batch scattered addresses.

## CLI recording on the board

On Metis, we recorded eight H723 signals in seven consecutive DTCM words
with a Horco CMSIS-DAP v1 probe over HID. We used a development build of
the CLI and MEM-AP. These measurements predate the scattered-read integration.
Both drivers used the same scheduler and ordinary `read_32`. Each percentage
is the median of three captures, calculated
as samples divided by samples plus missing slots across all eight streams.
The clocks are requested maxima.

| Per signal | SWD | Stock 0.32.0 | Patched 0.32.0 |
| --- | ---: | ---: | ---: |
| 500 Hz | 4 MHz | 99.90% | 99.90% |
| 500 Hz | 10 MHz | 99.90% | 99.90% |
| 1 kHz | 4 MHz | 76.07% | 97.65% |
| 1 kHz | 10 MHz | 87.02% | 99.46% |

Each capture started a new process and included startup. We alternated
the two builds and recorded 850 events per stream at 500 Hz or 2,200 at
1 kHz. The 1 kHz patched runs ranged from 92.96% to 99.60% at 4 MHz and
99.32% to 99.91% at 10 MHz. All 24 files replayed with continuous sequence
numbers including gaps, nondecreasing timestamps and the expected typed
values. All missing slots reported `late_poll`. The firmware's missed-tick
counter stayed at zero. These short captures measure host delivery. The
host can still read a firmware tick twice or skip one.

Separate 100 Hz captures at 400 kHz and 1 MHz delivered all 50 samples per
stream with both builds. Both also passed the desktop session test at
4 MHz, adding a second watch and recording and replaying both channels.
These physical checks covered one HID probe. USB bulk and fault recovery
still need hardware checks.

## What the host pays for

Opening a [memory interface](../crates/verlet-core/src/probe/link.rs)
on this AHB3 port reads IDR, CSW and CFG and configures CSW. The original
worker paid that cost on every poll. Reusing the interface still performs
a fresh RAM transfer for each polling turn.

| Single-word loop | 4 MHz | 10 MHz |
| --- | ---: | ---: |
| Reopen the interface for each word | 402 reads/s | 440 reads/s |
| Reuse one interface | 1,601 reads/s | 1,693 reads/s |

These are tight loops outside Verlet's scheduler. They measure the cost of
the transport call, including USB and the driver. They exclude timers, UI,
recording and queueing. Neither row promises a sustained watch rate.

## Combining transfers

This Horco probe uses HID and reports [four 240-byte packets](https://arm-software.github.io/CMSIS-DAP/latest/group__DAP__Info.html).
The [probe-rs 0.32.0 CMSIS-DAP driver](https://docs.rs/crate/probe-rs/0.32.0/source/src/probe/cmsisdap/mod.rs)
flushes queued setup writes before a block read. It fits 58 words in
each block request and waits for each response before sending the next.
At 10 MHz the stock driver delivered 146 kB/s for 232 bytes per call and
108 kB/s for 236 bytes. One extra word cost a second data request.

The prototype issued a [DAP_Transfer](https://arm-software.github.io/CMSIS-DAP/latest/group__DAP__Transfer.html)
containing a transfer address register write and up to 59 data register
reads. A response uses three header bytes and four bytes per word. Each
packet supplied its own address. All tests respected the driver's 1 KiB
auto-increment boundaries. The table shows decimal kB/s with an open interface.

| Request strategy | 32 B at 4 MHz | 32 B at 10 MHz | 1 KiB at 4 MHz | 1 KiB at 10 MHz |
| --- | ---: | ---: | ---: | ---: |
| Stock block read | 21.7 | 22.9 | 89.2 | 196.9 |
| Combined address and data | 34.9 | 57.6 | 88.8 | 214.6 |
| Combined, two requests in flight | — | — | 118.1 | 352.1 |
| Combined, four requests in flight | — | — | 117.5 | 364.6 |

A 32-byte read fits in one packet. At 10 MHz its median latency fell
from 1,315 to 522 µs. With four requests in flight a 1 KiB call still
took 2,879 µs. Large transfers suit buffered data. Making a live watch
wait for a full kilobyte can increase latency.

For scattered reads we checked eight words spaced 128 bytes apart against
known flash contents. At 10 MHz, eight separate reads delivered 231 sets/s.
Reading the entire 900-byte span delivered 228 sets/s. Putting eight
address and data pairs into a single command delivered 1,421 sets/s.
At 4 MHz those rates were 212, 102 and 726 sets/s. This test used immutable
flash to check response ordering. Live RAM can change during a command.

## Timing and consistency

The [bench firmware](../crates/verlet-firmware/examples/h723/src/main.rs)
updates a heartbeat and a triangle wave once per millisecond. A separate
host loop slept until an absolute deadline, skipped expired slots and
read 32 bytes in one combined request. In two five-second runs requesting
1 kHz at 10 MHz, it completed 5,000 and 4,994 reads. Respectively 337 and
66 reads finished after the next deadline. The two runs observed only
4,844 and 4,882 distinct heartbeats.

In the second run, 150 of 4,994 reads returned a wave value for the
heartbeat **one tick later** than the heartbeat in the same block. The
host reads the heartbeat first and the firmware can publish the next
wave before the host reads it. The firmware missed-period counter remained
zero. A successful block read gives no guarantee of a coherent frame.

Use host polling for the latest value. For per-tick analysis, have the
firmware publish complete frames with a sequence number and target time
into a bounded ring. Validate the slot generation around the payload,
report overwritten frames and never block the control loop. These tests
measured RAM reads only. RTT and a firmware ring need separate end-to-end
measurements including synchronization and loss accounting.

## Checking the managed worker

Record several adjacent RAM signals at the same rate. Include two signals
in one word, such as the bench's signed halfword and state byte. Check the
ELF for the layout in that build. Replay the file with
`verlet replay capture.mcap --instant --jsonl`. Values from one successful
block share a completion time. Compare the sample count with the sum of
samples and missing slots. Counting gap records alone understates loss
when a gap covers several slots.

A [slow poll](subscriptions.md#bounded-delivery) can finish after the
deadline of the next skipped slot. Replay preserves both events in sequence
order at the same timestamp. Check that each stream's clock never goes
backward even under overload.

## Prototype measurement conditions

For the transport loops and timing experiments outside Verlet, Metis ran
release Rust builds on arm64 macOS with a Horco CMSIS-DAP,
an STM32H723VG and MEM-AP over SWD. The [clock settings](https://arm-software.github.io/CMSIS-DAP/latest/group__DAP__SWJ__Clock.html)
are requested maxima. We did not measure SWCLK electrically. Rates are
medians of three runs of at least 440 ms for aligned DTCM reads and 750 ms
for the scattered flash test. Each DTCM run checked known scalar values.
Repeated reads of the first 1 KiB of flash checked packet ordering against
the flashed image. Timing runs used the same bench with no UI or recorder.
The results apply to this adapter and host. Recheck other probes separately.
