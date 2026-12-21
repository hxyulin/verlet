# Firmware declarations in Rust and C

This is a design proposal. The macros, headers and build tools shown here
do not exist yet. The [Rust firmware crate](firmware-sdk.md) supports scalar
declarations, RAM mirrors and an in-memory queue for checked scalar writes.
It also supports [checked writes over SWD](firmware-sdk.md#write-over-swd). Both examples
describe the same motor controller. A firmware author defines the records in the
project's language, then connects operations to existing functions.

The [host demo](../crates/verlet-core/src/demo.rs) implements this catalog
directly in Rust. Run `cargo run --features mock -- --mock capabilities --catalog` to see the full
declarations and `cargo run --features mock -- --mock capabilities` to see the mock runtime subset.

## Full ELF catalog

The ELF describes every declared operation. This example's [runtime selection](#what-happens-at-runtime)
lets clients monitor the motor and inspect its gains. It leaves configuration
writes and homing out of the firmware's runtime interface.

| Capability ID | Role | Operations |
| --- | --- | --- |
| `motor.state` | Signal | Read a `MotorState` or subscribe to samples of it |
| `motor.config` | Parameter | Read a `MotorConfig` or submit a complete replacement |
| `motor.home` | Procedure | Invoke with a `HomeRequest` and receive an invocation ID or a rejection |

The tree uses the capability ID as the default display path. Expanding a record
shows its fields. All three state fields have the same scalar type, but each
has its own unit.

```text
motor
├── state             MotorState · read, subscribe
│   ├── speed         f32 · rad/s
│   ├── current       f32 · A
│   └── temperature   f32 · °C
├── config            MotorConfig · read, write
│   ├── kp            f32 · 0 to 100
│   └── ki            f32 · 0 to 10
└── home              HomeRequest → InvocationId
```

The gain limits are specific to this example. A dashboard can use them to
validate edits. Firmware still decides whether the pair is safe to apply.
Each capability lists its roles separately from its operations. Adding a
second role changes how clients present the value without granting access.

## Rust

The derive reads the native field types. Field attributes supply information
the compiler cannot infer. The capability declarations live separately so
another motor can reuse the same records with different IDs and handlers.

```rust
#[derive(verlet::Record)]
struct MotorState {
    #[verlet(unit = "rad/s")]
    speed: f32,
    #[verlet(unit = "A")]
    current: f32,
    #[verlet(unit = "°C")]
    temperature: f32,
}

#[derive(verlet::Record)]
struct MotorConfig {
    #[verlet(min = 0.0, max = 100.0)]
    kp: f32,
    #[verlet(min = 0.0, max = 10.0)]
    ki: f32,
}

#[derive(verlet::Record)]
struct HomeRequest {
    #[verlet(unit = "rad")]
    offset: f32,
}

verlet::catalog! {
    "motor.state" {
        roles: [signal],
        read: snapshot,
        subscribe: poll(snapshot),
    }
    "motor.config" {
        roles: [parameter],
        read: read_config,
        write: apply_config,
    }
    "motor.home" {
        roles: [procedure],
        invoke: start_home,
    }
    runtime {
        "motor.state": [read, subscribe],
        "motor.config": [read],
    }
}
```

The proposed Rust API takes the operation types from the handler signatures.
The application supplies these functions. Their bodies depend on how the
controller shares state with the instrumentation task.

| Handler signature | Responsibility |
| --- | --- |
| `fn snapshot() -> Result<MotorState, Reject>` | Copy state from one control tick |
| `fn read_config() -> Result<MotorConfig, Reject>` | Return the active gains |
| `fn apply_config(next: MotorConfig) -> Result<(), Reject>` | Validate and commit both gains |
| `fn start_home(request: HomeRequest) -> Result<InvocationId, Reject>` | Queue a homing request |

## C

The C version leaves existing structs untouched. A field list beside the
declaration selects exported members. The proposed macros use the enclosing
record type to check member names and infer supported scalar types. In this
example the target's `float` must match the schema's 32-bit float.

```c
#include <verlet.h>

typedef struct {
    float speed;
    float current;
    float temperature;
} MotorState;

typedef struct {
    float kp;
    float ki;
} MotorConfig;

typedef struct {
    float offset;
} HomeRequest;

VERLET_RECORD(MotorState,
    VERLET_FIELD(speed,       VERLET_UNIT("rad/s")),
    VERLET_FIELD(current,     VERLET_UNIT("A")),
    VERLET_FIELD(temperature, VERLET_UNIT("°C")));

VERLET_RECORD(MotorConfig,
    VERLET_FIELD(kp, VERLET_RANGE(0.0f, 100.0f)),
    VERLET_FIELD(ki, VERLET_RANGE(0.0f, 10.0f)));

VERLET_RECORD(HomeRequest,
    VERLET_FIELD(offset, VERLET_UNIT("rad")));

VerletStatus snapshot(MotorState *out);
VerletStatus read_config(MotorConfig *out);
VerletStatus apply_config(const MotorConfig *next);
VerletStatus start_home(const HomeRequest *request, VerletInvocationId *out);

VERLET_CATALOG(motor,
    VERLET_CAPABILITY("motor.state",
        VERLET_ROLES(SIGNAL),
        VERLET_READ(MotorState, snapshot),
        VERLET_SUBSCRIBE(MotorState, VERLET_POLL(snapshot))),
    VERLET_CAPABILITY("motor.config",
        VERLET_ROLES(PARAMETER),
        VERLET_READ(MotorConfig, read_config),
        VERLET_WRITE(MotorConfig, apply_config)),
    VERLET_CAPABILITY("motor.home",
        VERLET_ROLES(PROCEDURE),
        VERLET_INVOKE(HomeRequest, VerletInvocationId, start_home)),
    VERLET_RUNTIME(
        VERLET_EXPOSE("motor.state", READ, SUBSCRIBE),
        VERLET_EXPOSE("motor.config", READ)));
```

In C, the operation names its input or output type explicitly. The build should
reject an incompatible function signature. Only a successful status makes an
output parameter valid. The encoder reads the declared fields individually
so padding and private members never enter the wire format.

## What happens at runtime

The build emits the full catalog in the ELF's non-loadable `.verlet` section.
It generates the runtime descriptors and request handlers from the same
explicit list of capability IDs and operations. Omitted operations have no
runtime binding. Adding a new operation to a declaration leaves runtime
exposure unchanged until the author selects it.

The [runtime subset](types.md#schema-and-identity) includes `MotorState`,
`MotorConfig` and their field types. Only the omitted invocation uses
`HomeRequest`, so this build can leave that type out of the runtime schema.

| Client has | What it can discover |
| --- | --- |
| ELF alone | All three declarations and their schemas, with no live access |
| Runtime connection alone | Read or subscribe to state. Read configuration, including gain limits |
| Runtime connection and matching ELF | All three declarations. Configuration writes and homing remain unavailable over this connection |
| Runtime connection and mismatched ELF | Only the runtime declarations |

Selecting `invoke` on `motor.home` would let the firmware receive a homing
request. The handler can reject it. An invocation ID means the firmware
accepted the request. The client must follow that ID to learn the outcome.

### Two plots, one observation

Suppose the plots request speed and current at the same rate over the same
binding. These are the two [field selections](types.md#field-selection),
shown as illustrative request fragments.

```json
[
  {"capability": "motor.state", "select": [{"field": "speed"}]},
  {"capability": "motor.state", "select": [{"field": "current"}]}
]
```

The session requests one subscription to `motor.state`. On each due tick the
firmware calls `snapshot` once. For a record containing `8.0`, `1.5` and `36.0`,
the plots receive `8.0 rad/s` and `1.5 A` with the same source timestamp.
The controller must copy a consistent snapshot itself. The record declaration
alone cannot guarantee coherence.

### Enabling gain edits in a development build

The example above displays the active gains in a read-only editor. To enable
edits, change just the runtime selection for `motor.config` to
`"motor.config": [read, write]` in Rust or
`VERLET_EXPOSE("motor.config", READ, WRITE)` in C.

The editor reads `{kp: 2.0, ki: 0.2}`. The user changes `kp` to `2.5`.
The editor submits `{kp: 2.5, ki: 0.2}` to `apply_config` in one operation.
The handler validates both gains before applying either. On rejection the
active configuration stays unchanged. The field selector grants no separate
write to `kp`.

## Firmware resource limits

### What the build includes

Keep the full `.verlet` catalog outside every loadable ELF segment. An
offline declaration must not keep a handler or its strings in the flashed
image. With no runtime operations selected, the catalog alone should cost
zero target flash and RAM.

For the selected operations, generate read-only tables in flash. Share type
definitions and strings across the table. Include all reachable field names,
units, limits and signatures so a host can discover the interface without an
ELF. Serve the tables in bounded chunks directly from flash. Keep the Rust
host's owned descriptors, JSON formatting and recording buffers on the host.

Build only the handlers and codecs the selected operations need. A device
that only reports measurements can omit writes, invocations and their input
decoders. Choose transports independently. Enabling USB grants no operations.

### What runs on a tick

At connection time the host maps stable capability IDs and operations to
numeric handles advertised by this runtime. Discard handles on reconnect,
reset or a change of build or schema. The target checks each requested
operation against the live binding. A handle conveys no additional access.

Give each build explicit limits on active subscriptions, encoded bytes per
observation and queued bytes. Check maximum sizes using the declared bounds.
Refuse a subscription that cannot fit before starting it. Keep existing
subscriptions running. Resolve the source and sampling schedule once at
setup. An idle controller does no periodic encoding or catalog traversal.

On a due tick, capture the agreed snapshot and its source time into bounded
storage. Do the transport work outside the control loop. Advance the source
sequence even when the queue is full. Retain a count of missed samples so
the [host session](architecture.md#sharing-a-subscription) can report the
loss when delivery resumes. The controller never waits for a USB transfer
or a reader. A write or procedure reply needs separate capacity so a full
sample queue cannot silently discard an acknowledgment.

### Sharing USB

Where a product already runs USB, reuse its device stack. Prefer a separate
vendor interface with bulk IN and OUT endpoints for Verlet. Check available
endpoints, FIFO space and service latency alongside existing traffic. Keep
the updater independent. Recovery must work with no running application
and no Verlet catalog.

### Fleet H7 acceptance targets

These are initial targets for a Fleet integration. Other boards choose their
own limits. The STM32H723 build should retain Fleet's 384 KiB application
slot and its planned two-slot update layout.

| Resource | Initial target | How to check |
| --- | --- | --- |
| Added flash | At most 32 KiB | Compare release images using flash load addresses, including initial RAM contents. |
| Added static RAM | At most 4 KiB | Count data, zeroed and uninitialized storage, task state and queue buffers. Measure stack high-water use separately. |
| Added control-loop time | Under 10 µs per 1 ms tick | Measure worst observed time and deadline misses under load, including concurrent vision traffic and a stalled host. |

Compare the same application, compiler settings and transport with Verlet
off and on. Count the extra interface, buffers and tasks in the delta. If a
board needs a new USB stack, measure that cost separately and include it
in the final image and RAM totals. Check each memory region independently.
Record the exposed operations, rates, maximum message sizes and queue depths
with the results. These targets still need a complete SDK build and bench tests.

## First SDK checks

- Build both examples and compare field names, types, units, ranges, roles
  and operation signatures after resolving each schema's local type IDs.
- Load the runtime subset without the ELF. Resolve both plots and the read-only
  editor without a missing type reference.
- Attach the matching ELF. Verify that direct requests to write configuration
  or invoke homing still fail before `apply_config` or `start_home` runs.
- Enable configuration writes in the development build. Verify that the only
  additional runtime operation is `motor.config` write.
- Count calls to `snapshot` with both plots open. Closing one plot must leave
  the other running at the same rate.
- Compare builds with no SDK, an offline catalog alone and the read-only
  runtime. Verify that an offline-only operation adds no loadable data or code.
- Pause host reads until the queue fills. Check that control ticks continue,
  the next delivery accounts for lost samples and memory use stays bounded.
