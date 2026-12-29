# Operation failures and sample gaps

The Rust session and CLI share [stable error codes](../crates/verlet-core/src/error.rs).
A script can match a code without parsing a diagnostic message.

## What happened to the request?

Suppose a development build exposes [gain edits and homing](firmware.md#what-happens-at-runtime).
A client submits a complete gain record or asks the controller to home a motor.
Before sending another request, the client needs to know what happened to the first one.

| Evidence | What the client knows | Example response |
| --- | --- | --- |
| The host stopped before dispatch | The target never received this request. | Highlight the out-of-range gain or show the missing binding. |
| The target explicitly rejected the request | The target declined the operation without applying it. | Keep the edited gains and explain why the controller refused them. |
| The target acknowledged success | A write took effect. An invocation returned a result or the ID of accepted work. | Show the new gains or follow the invocation ID. |
| The target reported success with an invalid result | The handler reported success, but the client cannot use the reply. | Report the schema violation. Check homing status before acting again. |
| Dispatch started and no definitive reply arrived | The request may have taken effect. | Show the uncertainty. Reconcile with the target if possible. |

Never automatically replay a write or invocation, including through a different
binding. A fresh read can confirm the current gains. It may be impossible to
tell whether a particular homing request ran. An invocation ID confirms
acceptance only. Completion belongs to [procedure status](capabilities.md#operations-types-and-roles).

## Rust API

`Session::write` returns `Result<(), Error>`. `Session::invoke` returns
`Result<Value, Error>`. Each [mock handler](../crates/verlet-core/src/mock.rs)
has its own input and result.

| Handler | Callback |
| --- | --- |
| Sample | `Fn(u64) -> Result<Value, SourceError>` |
| Write | `Fn(Value) -> Result<(), CallError>` |
| Invoke | `Fn(Value) -> Result<Value, CallError>` |

`Error::Call { id, operation, cause }` preserves the typed `CallError`.
Rust callers can distinguish a lost connection from another failure
without parsing a message. `Error::code()` groups failures by what a client
can conclude about the request.

| Write or invoke result | Code | Handler calls |
| --- | --- | --- |
| Lookup, exposure or binding check failed | Existing lookup or binding code | 0 |
| Already disconnected | `disconnected` | 0 |
| Wrong input shape, scalar type or limits | `type_mismatch` | 0 |
| `CallError::Rejected("armed".into())` | `rejected` | 1 |
| `CallError::Failed(reason)` or `CallError::Disconnected` | `outcome_unknown` | 1 |
| `Ok(value)` fails the declared output schema | `invalid_result` | 1 |

Dispatch begins when the session calls the selected mock handler. A handler may
return `Rejected` only if it declined the operation without applying it. If it
could have changed state and cannot confirm success, use `Failed` or
`Disconnected`. A disconnect also closes the target for all sessions.
Provider messages are for people. Scripts branch on the code.

For example, `motor.home` expects a request with an `offset` field and returns
an invocation ID. A missing `offset` fails locally. If a valid request reaches
the handler and it returns `Ok(Value::U64(42))`, the session reports
`invalid_result`. The integer does not establish an invocation ID or prove
that the motor moved. A future transport that cannot decode even the success
status must report `outcome_unknown`.

## Reads and watches

The session checks the selector against the descriptor before sampling. It
validates the whole observation before extracting a field. A missing required field or a short
fixed array violates the schema. A short bounded array can be valid.

| Condition | One read | Active watch |
| --- | --- | --- |
| Unknown field or index outside the declared maximum | `invalid_selection` | Refuse to open the watch before sampling. |
| Valid index absent from this bounded array | `element_absent` | Emit a gap for this selection and continue. |
| Source missed an observation | `sample_gap` | Emit a gap for every selection sharing that observation and continue. |
| Driver missed deadlines | Does not apply | Report the skipped range to every watch due for those slots. |
| Reader fell behind retained history | Does not apply | Report an overrun only to that reader. |
| Observation violates the schema | `invalid_result` | Report the error once and stop the affected watch. |
| Source failed permanently or reached its retry limit | `source_failed` | Report the error once and stop the affected watch. |
| Target disconnected | `disconnected` | Stop sampling immediately. Each watch drains earlier events, then reports the disconnect once. |

A RAM watch reports a transfer failure as
`GapReason::Source` with the diagnostic `probe read failed: …`.
Each later poll uses its normal deadline.
At least three consecutive failures spanning one second or more end that
subscription with `source_failed`.
A successful transfer starts the count again.
Permanent errors such as an unsupported width or invalid address end it immediately.
One-shot reads and explicit stream failures still return the first error.

For example, `motors` has room for four elements. Its length changes from two
to one and back to two. A watch on `motors[1]` delivers sample 0, a gap at 1
and sample 2. A watch on `motors[0]` receives all three samples. Both use the
same three observations. An attempt to select `motors[4]` fails at setup.

The mock caches the whole observation or its failure before selection. The
session attaches `Read` or `Subscribe` to `Error::InvalidResult` at delivery.
An absent element affects only the selection that requested it.

`WatchEvent::Gap` carries a typed `GapReason`. A source that reports the text
`"late_poll"` still yields `GapReason::Source`.

| Rust reason | JSON Lines code |
| --- | --- |
| `GapReason::LatePoll` | `late_poll` |
| `GapReason::BufferOverrun` | `buffer_overrun` |
| `GapReason::ElementAbsent { index, len }` | `element_absent` |
| `GapReason::Source(String)` | `sample_gap` |

If the driver skips three polling deadlines, all readers due throughout that period
see a `late_poll` gap covering three slots. A reader that misses a retained
gap due to [buffer eviction](subscriptions.md#bounded-delivery) sees
`buffer_overrun` for the lost range. It never counts those slots twice.

## Managed probes

A competing attachment to an interface already reserved in this process
fails with `probe_busy`. A full read queue returns `queue_full` without
issuing a transfer. A caller can submit a fresh read later. Closing a
connection returns `disconnected` to blocked readers.
[Link recovery](runtime.md#recovering-a-managed-probe)
keeps the same attachment when the worker confirms the same boot.
Reconnecting after a terminal disconnect creates a new attachment.
The runtime never retries through a different mode.

## CLI and scripts

Invalid arguments exit with 2.
Other errors exit with 1. Structured modes write one error to stderr and
preserve complete records on stdout. A read of an absent element might report

```json
{"code":"element_absent","message":"index 1 is absent from an array of length 1"}
```

A watch writes gaps to stdout and counts each gap record toward `--count`.
Each gap includes a stable `code` and diagnostic `reason`. The middle frame
of the bounded array watch emits

```jsonl
{"kind":"gap","stream":1,"sequence":"1","time_us":"1000","count":"1","code":"element_absent","reason":"index 1 is absent from an array of length 1"}
```

Two existing cases change for scripts. A malformed observation moves from
`type_mismatch` to `invalid_result`. A temporarily absent element moves from
`invalid_selection` to `element_absent` on read and a gap on watch.
The desktop, CLI and MCP support [checked parameter writes](parameter-tuning.md).
Procedure invocation remains available through the Rust API.

## Mock state and callbacks

- Once the handler returns success, cache cleanup cannot turn that success
  into a disconnect error. If the handler disconnects the target and returns
  `Ok(())`, the write succeeds and the next read reports `disconnected`.
- The mock clears all cached observations before a write or invocation returns
  success, `invalid_result` or `outcome_unknown`. A procedure can change other
  capabilities. Overrides, the clock and watch deadlines stay intact. Local
  validation failures and explicit rejections leave the cache intact.
- Reads that already captured an observation may finish with it. A read
  started after the call returns gets a fresh observation, even at the same
  target time. Clients share that observation until the next change.
- The mock tracks each signal being generated on the current thread.
  A nested read that would re-enter the same generator returns `source_failed`,
  even after a write clears the cache. Another target can use the same
  capability ID independently. The guard cannot detect cycles across threads.
