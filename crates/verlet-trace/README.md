# verlet-trace

Firmware and host tools use the same execution events. The default build
uses only `core`. Enable `timeline` on the host to reconstruct intervals.

A task can be ready while another task is running. For example, one
executor can produce the following events, in target microseconds.

| Time | Event |
| ---: | --- |
| 25 | `PollBegin(1)` |
| 100 | `Ready(2)` |
| 300 | `PollEnd(1)` |
| 300 | `PollBegin(2)` |
| 420 | `PollEnd(2)` |

Task 2 waited 200 µs in the queue and its poll took 120 µs. The poll
duration includes time spent in any interrupt that preempted it. These
events alone cannot identify what woke task 2.

## Producer contract

- Keep one monotonic target clock per capture. Preserve the observed order
  of events at the same timestamp. Start a new capture on reset.
- Treat IDs as opaque. A new `Spawn` starts a new task lifetime, even if a
  pool reused the previous ID. A task may have no name, and several tasks
  may share one.
- A `Ready` during a poll can queue the next poll. An `End` inside the last
  poll can precede its `PollEnd`.
- Report dropped observations with `Lost` before the next retained event.
  An interval crossing that boundary has unknown duration.

The Rust layout of an event is internal. Store recordings through
[`verlet-recording`](../verlet-recording) so that readers do not depend on
the producer's enum layout, alignment or byte order.
