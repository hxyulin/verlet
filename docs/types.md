# Types, values and recordings

Verlet uses one logical type system on the host. Firmware keeps its native types and can
emit fixed descriptors and bounded messages without a heap. The desktop, CLI, Rust API and
agents can inspect a new device without compiling its Rust or C definitions into Verlet.

## From a binding to a value

Consider a motor current available through two [bindings](capabilities.md).

| Binding | Source representation | Decoded value |
| --- | --- | --- |
| SWD | A little-endian `f32` at a symbol address | `10.0 A` |
| CAN decoder | Signed count `8192` scaled by `20 / 16384` A per count | `10.0 A` |

Both can supply `motor.current` if the provider declares the same identity, meaning and unit.
The binding owns offsets, byte order, scaling and framing. The schema describes an `f32`
in amperes. A plot can show milliamperes without changing the recorded value. A decoder
that can read current does not automatically know how to write it.

## Schema and identity

The host supports booleans, signed and unsigned 8-, 16- and 32-bit integers,
`f32`, `u64`, invocation IDs, named records and fixed or bounded arrays. Rust descriptors hold resolved types. `Schema` gives
each distinct type a local index when building a catalog or a stream header.
The table below describes the wider planned type system.

A schema contains a table of type definitions. A `TypeId` is a zero-based index local to
one schema revision. Fields, array elements and operation signatures reference these IDs.
Use the capability's stable ID across sessions. Never compare type indices across builds.

The runtime subset includes every type referenced by its advertised operations. A matching
ELF can contribute more entries and bindings. Resolve references within their source tables
before comparing types. Accept a binding only when its operation signature and units agree
with the capability after explicit conversion. Surface conflicts with their sources.

| Logical type | Information the schema carries |
| --- | --- |
| Scalar | Boolean, signed or unsigned integer of 8, 16, 32 or 64 bits, `f32` or `f64` |
| Enum | Integer tag type, named tags and optional typed payloads |
| Record | Ordered, named fields with a type for each field |
| Array | Element type and fixed count or maximum count |
| String | UTF-8 text with a byte limit |
| Bytes | Uninterpreted bytes with a fixed length or byte limit |

Represent an optional value as an enum with `None` and `Some(T)`. A missing sample means
the host did not receive a value. A received `None` is a valid observation.

Attach units, valid ranges and display hints to a field or operation value. Two fields can
share a scalar type while measuring different quantities. Preserve integer widths and exact
values until presentation. Convert to plotting coordinates only at the renderer.

For writes and procedure arguments, validate the shape, range and units before I/O. Reject
lossy integer casts, unknown tags and values outside declared limits. A writable binding
must define its own encoder. Firmware remains responsible for validating requests.

## Field selection

The `--mock` demo accepts `--select speed` with `read motor.state` or `watch motor.state`.
The Rust equivalents are `Session::read_selected` and `Session::watch_selected`.
Structured output keeps the parent ID and records the selection as a sequence
of field and index steps. A selected stream describes only its emitted type.

A selection starts at the result of a read or the sample type of a subscription.
An empty selection returns the whole value. Each step names a record field or
indexes an array. For example, selecting the current of the second motor in a
record uses the steps `field("motors")`, `index(1)`, `field("current")`.

Resolve the steps against the operation's schema. Report unknown fields,
incompatible steps and out-of-range fixed indices before sampling. Check a
variable-length array against its actual length when the sample arrives.
A valid index beyond the current length returns `element_absent` on read.
A watch reports a [gap](failures.md#reads-and-watches) and keeps sampling.
Resolve saved selections again on a schema change. A field's position in a
record can change between builds.

When two compatible watches select `speed` and `current` from
[`motor.state`](capabilities.md#selecting-fields-of-a-structured-value), sample
the record once and extract both values. Each field keeps its own type and unit.
Both share the source timestamp, binding and snapshot guarantees. A gap in the
source affects both fields. A slow client can miss a delivery independently.

## Inspecting firmware memory

The DWARF provider keeps target layouts separate from the logical schema. It resolves field
offsets, padding, bit fields, pointer width and variant selection for the matching image.
Show pointers as target addresses. Follow them only on an explicit, bounded read. Without
evidence of an active union member, show the raw storage and let the user select a view.

Validate references, nesting, lengths and arithmetic before reading or allocating. Reject
recursive inline layouts. Preserve unknown enum tags and bounded opaque data for inspection.
If the size or layout is unknown, report that limitation. Never infer a write layout.

## Samples and replay

Send the schema once, then send values with a stream ID, sequence and timestamp. The stream
description identifies the capability, binding, clock, time unit and schema revision. Keep
target time distinct from host arrival time. Record gaps and invalid samples explicitly.
An SWD poll of several fields may span multiple firmware ticks. Mark it as such unless the
binding guarantees a coherent snapshot.

The session can keep scalar streams in typed buffers and decode record fields on demand.
Save the schema and stream descriptions with each recording so replay needs neither the ELF
nor a live device. On a schema change, start a new stream before decoding more samples.

## Host output

The [CLI](guide.md#use-the-cli-from-a-script) uses the same descriptor for
operation inputs and outputs, record fields, reads and streams. Its `type` is
a zero-based index into a local `types` table. The descriptor carries any
`unit` and optional input constraints. `min` and `max` are inclusive.
A two-value `choices` array allows only those exact alternatives. Resolve
the index in the table that describes the value.

For [enum signals](firmware-sdk.md#enum-signals) the descriptor also carries
`"variants":{"policy":"open","tags":[[0,"Idle"],[4,"Tracking"]]}`.
Tags follow declaration order. A sample still contains the exact integer,
including values missing from the table. The first matching name is the
display label.

- Each capability has one table for all its [operations](capabilities.md#mock-capability-metadata).
- Each read includes the types needed for its value. A scalar needs one entry.
- Each watch sends the table once. Match the stream's `schema` to the schema
  record's `id`, then look up `schema.types[stream.type]`.

A selection keeps the parent capability ID and records each field or index
in `select`. The descriptor and table describe just the selected value.
For example, a single read of the current from `motor.state` is self-contained.

```json
{"target":"sim-1","capability":"motor.state","binding":"mock","select":[{"field":"current"}],"types":["f32"],"type":0,"unit":"A","time_us":"0","value":1.5}
```

The same selection on a watch sends its schema and descriptor once.
The stream names its binding and acquisition method. The clock record
identifies the timestamp domain (`host` or `target`). A stream
ID belongs to the capture. It can differ from both the firmware subscription
handle and the stream ID another client uses for the same observation.
This example uses `--binding telemetry --rate 100` and illustrates a source
losing two frames.

```jsonl
{"kind":"schema","id":1,"types":["f32"]}
{"kind":"stream","id":1,"target":"sim-1","capability":"motor.state","binding":"telemetry","acquisition":"stream","select":[{"field":"current"}],"schema":1,"type":0,"unit":"A","rate_hz":100}
{"kind":"clock","stream":1,"source":"target","unit":"us"}
{"kind":"sample","stream":1,"sequence":"0","time_us":"0","value":1.5}
{"kind":"gap","stream":1,"sequence":"1","time_us":"10000","count":"2","code":"sample_gap","reason":"queue full"}
{"kind":"sample","stream":1,"sequence":"3","time_us":"30000","value":1.5}
```

`time_us` is the source timestamp on reads, samples and gaps. A gap starts at
the first missing sequence and covers `count` observations. The example loses
sequences 1 and 2. Within each stream, timestamps can tie. Keep sequence
order when a [late polling gap](subscriptions.md#bounded-delivery) starts
at the same time as the preceding sample.

Booleans use JSON booleans. Integers up to 32 bits use JSON numbers.
Timestamps, sequences, gap counts, `u64` values and limits, and invocation IDs
use decimal strings to preserve all 64 bits. Schema indices, array lengths,
selection indices, stream and schema IDs, and rates remain JSON numbers.
Non-finite floats use `"NaN"`, `"Infinity"` and `"-Infinity"`. The referenced
type distinguishes these strings from text. The planned byte type uses hex.

### Updating scripts

- Read scalar metadata from the operation's `output`. Capability entries no
  longer duplicate `type` and `unit` at the top level.
- Replace the old read type name and composite `type_id` with `read.types[read.type]`.
- On samples and gaps, use `time_us` in place of `time`. Parse `sequence` and
  gap `count` as decimal integers before doing arithmetic.

## First checks

- Watch two fields and the whole record at one target time. Count one source
  call and compare both field values and timestamps with the record.
- Resolve a saved selection after reordering fields. Report a missing field
  if it was removed. Never substitute a different field at the old position.
- Decode the motor example through both bindings and compare the typed results.
- Decode the selected read and stream above with the same descriptor logic.
  Replay without an ELF and check the two missing sequences.
- Round-trip `9007199254740993` as a timestamp, sequence and `u64` value.
- Reject out-of-range writes, oversized arrays and invalid type references before I/O.
- Keep an unknown enum tag inspectable and distinguish a valid `None` from a stream gap.
