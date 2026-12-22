# Devices, bindings and capability discovery

The user selects a target and an operation. The session explains how it can perform that
operation and what is missing when it cannot.

## What connects to what

| Concept | Responsibility | Example |
| --- | --- | --- |
| Target | The board or core being inspected | An STM32H723 running motor control |
| Device | Hardware or service the host discovers | A debug probe, a USB peripheral or a TCP service |
| Interface | A function exposed by a device | A probe's debug interface or its virtual serial port |
| Transport | Carries data between host and target | SWD through a probe or USART through a serial port |
| Session | Owns connections and schedules requests | A desktop plot and CLI recording share a probe |
| Capability | Something a client can use | Watch motor speed in rad/s |
| Binding | One way to perform an operation | Poll a symbol via SWD or subscribe through the serial runtime |
| Provider | Supplies capability descriptions and bindings | A DWARF reader or a serial decoder |

One target may be reachable through several devices. Moving a probe to another board must
invalidate the previous target's bindings and write permissions.

## Session capability map

The [CLI catalog](guide.md#use-the-cli-from-a-script) lists typed capabilities
and their operation bindings. Other features live on the session. For
example, a session can have an empty catalog and still provide RTT logs.

| What can I use? | Current route | How the client finds it |
| --- | --- | --- |
| Signals and parameters | Probe memory, serial runtime or mock, depending on the operation | `Session::discovery()` lists descriptors and bindings. Check read, subscribe and write separately. |
| [RTT console](desktop.md#read-an-rtt-console) | Probe → SWD → RTT up channel | `SessionStatus::rtt_address` reports opt-in. The first read checks the channel and can advance its read offset in RAM. |
| [Task trace](desktop.md#inspect-tasks) | Serial → Verlet runtime | The first trace request checks profiler support. The daemon allows one reader per session. |
| [Probe diagnostics](probe-rs.md) | Probe → SWD | Session status reports transfer statistics and the probe clock. |
| [Serial diagnostics](guide.md#connect-over-serial) | Serial → Verlet runtime | Session status reports the negotiated link and counters. |

RTT is the only console today. The worker keeps one byte history per up
channel. Readers choose text, hex or `defmt` independently. Only `defmt`
needs a matching ELF to decode the bytes.

USART can carry different protocols. **Connect → Serial** sends binary
Verlet requests, so it needs a port running the firmware runtime. A future
raw serial console should open in receive mode without sending a handshake.
Give one session owner exclusive access to the port in either mode.

### Proposed discovery view

Combine the existing catalog and session status in one view for desktop,
CLI and MCP. Keep the typed catalog intact. For each action show its route,
availability, reason and any side effects. For example, an RTT-enabled
session can report the address while channel availability remains unknown.
Listing channels must never drain a buffer. A missing decoder should block
only that view. Sending bytes needs its own operation and permission.

## One tree, multiple bindings

The tree groups capabilities for people. Each declared capability has a stable, namespaced ID, a display
path, a schema and operations. A binding says how to perform one operation, what it requires
and which source declared it. The same ID can have several bindings. Matching labels alone
never establish equivalence.

This design example includes proposed serial console and SWO support.

```text
stm32h723
├── debug
│   ├── memory.read          available via SWD
│   ├── symbols.watch        blocked · matching ELF required
│   └── trace.swo            UART unsupported · probe lacks this mode
├── streams
│   ├── console              serial · read/write
│   └── logs                 RTT up 0 · read only
└── firmware
    └── motor
        ├── speed            signal · rad/s
        ├── kp               parameter
        ├── home             procedure
        ├── fault            event
        └── history          trace
```

## Selecting fields of a structured value

Firmware can declare one capability, `motor.state`, whose read and subscribe
operations return a `MotorState` record. A client can select the whole record or
expand it in the tree and select individual fields.

```text
motor
├── state            MotorState · read, subscribe
│   ├── speed        f32 · rad/s
│   ├── current      f32 · A
│   └── temperature  f32 · °C
├── config           MotorConfig · read, write
└── home             procedure · invoke
```

Here `motor` is a display group. The provider declares `motor.state`, `motor.config`
and `motor.home`. The client derives the three fields under `state` from the
[result schema](types.md#field-selection). It can offer each field in search,
plots and the CLI without asking the provider to register three more signals.

Keep the capability ID and the selection separate. A request for the `speed`
field of `motor.state` is distinct from a request for a separately declared
capability named `motor.state.speed`. Both can exist. Clients must preserve
that distinction when saving a dashboard or recording a stream.

Selecting a field grants no additional operations. For example, a write to
`motor.config` may require the firmware to validate all gains together. An editor
can show one gain, but it must submit the complete configuration unless the
provider explicitly supports a partial write.

The [Rust and C firmware examples](firmware.md) declare this same motor and
show what clients can discover with and without a matching ELF.

## Operations, types and roles

An operation says what a client can request. Its [types](types.md) specify the input and
output. Roles suggest how to present the result. An entry can have several roles or none.
A gain can be a parameter in an editor and a signal in a plot. A read-only parameter never
gains a write operation just because the client displays an editor.

| Operation | Input | Result |
| --- | --- | --- |
| Read | Optional selector, such as a trace range | One value |
| Write | A proposed value | Acknowledgment or rejection |
| Subscribe | Sampling options or filter | A subscription ID and typed samples |
| Invoke | Procedure arguments | A result or an invocation ID for ongoing work |
| Cancel | Subscription or invocation ID | Cancellation outcome |
| List | Optional filter and cursor | A page of entries |

Each operation declares its own input, output and possible errors. For an ongoing procedure,
acceptance and completion are separate outcomes. Expose progress and completion through
readable status or events keyed by invocation ID. Cancellation is optional.

The five built-in roles cover common instrumentation tasks. Providers can add namespaced
roles. An unfamiliar role still works with generic clients through its operations and schema.

| Role | Meaning | Typical operations |
| --- | --- | --- |
| Signal | A current measurement or state | Read, subscribe |
| Parameter | A setting, possibly read-only | Read, write, subscribe |
| Procedure | An action the firmware can accept or reject | Invoke, cancel |
| Event | Something that happened | Subscribe |
| Trace | Retained history, such as a frozen CAN capture | List, read a range |

A terminal uses a byte stream directly. Serial ports, RTT channels and USB interfaces can
provide streams. Preserve direction, framing and interface-specific controls such as baud rate.
A decoder can turn one stream into many signals and events. Clients can inspect the schema of
an unfamiliar type even without a custom viewer.

## Mock capability metadata

The mock target exposes a single source named `mock`. Each binding describes
one operation. The CLI uses the same descriptor for its tree and JSON output.
Each operation describes its input or output, including any unit and limits.
Its [type index](types.md#host-output) refers to the capability's own `types` table.
For example, a provider can allow reads while a missing clock blocks subscriptions.

```json
{
  "id": "adc.0",
  "path": "inputs.voltage",
  "roles": ["signal", "lab.voltage"],
  "types": ["f32"],
  "operations": [
    {"operation": "read", "output": {"type": 0, "unit": "mV"}},
    {"operation": "subscribe", "output": {"type": 0, "unit": "mV"}}
  ],
  "bindings": [
    {"id": "mock", "source": "mock", "operation": "read", "status": "available"},
    {"id": "mock", "source": "mock", "operation": "subscribe", "status": "blocked",
     "reason": "clock_missing", "acquisition": "poll", "clock": "target", "max_rate_hz": 1000}
  ]
}
```

`MockSignal::only` restricts operations. `with_status` sets an advertised
operation's readiness. The session rejects unavailable bindings before calling
the source. `with_roles` replaces the default signal role and accepts an empty list.
The role and unit parsers map built-in names to their canonical variants.
Custom roles use dotted names. Target, capability and binding IDs exclude whitespace,
control characters and empty path segments.

## Where declarations come from

Use one schema across four sources. Firmware authors declare each capability once
and [select individual operations for runtime exposure](firmware.md#what-happens-at-runtime).
The build rejects selections that name an unknown capability or an operation
it does not declare. Firmware advertises and dispatches only selected operations.
Selecting `read` implies neither `subscribe` nor `write`.

| Source | Use |
| --- | --- |
| ELF | Prefer build-generated descriptors in a non-loadable `.verlet` section. |
| Runtime | Advertise a build ID and a self-contained subset over RTT, USB or serial. |
| Sidecar | Optional for existing firmware. Prefer generated files tied to a build ID. |
| Plugin | Decode an existing protocol or derive new capabilities from session resources. |

For example, USB alone might expose motor speed and faults. A matching ELF with DWARF can add
source locations and a memory binding for speed. That binding still needs a probe.
The [signal discovery guide](elf.md) describes how to resolve a C, C++ or Rust
variable without confusing its linker name with a capability ID.

The CLI accepts an explicit ELF path. A future integration could locate a candidate with `plfw info --firmware <id> --json=2`
and the selected profile. File presence alone cannot establish a match.

If the build IDs disagree, ignore build-specific declarations and keep the runtime subset.
If identity is unknown, require explicit artifact selection and report it as unverified.
Keep conflicting schemas separate and identify both sources. The running firmware decides
which operations it accepts. Metadata cannot grant permission to write or substitute a memory
write for a firmware procedure.

## Resolving an operation

A `BindingId` identifies one route within a connection, capability and
operation. Several bindings can have the same provider (`Source::Mock`).
A read and a subscription can both use the ID `mock`. Resolve an ID against
the requested operation.

`Session::watch` and `watch_selected` choose the first available subscribe
binding in declaration order that supports the requested rate.
`Session::watch_with` also accepts a binding ID and a required clock through
`WatchOptions`. Selection happens before the session looks for a subscription
to share. A pinned binding excludes all other routes.

| No matching route | Error code |
| --- | --- |
| No exposed subscribe operation | `unsupported_operation` |
| Unknown explicit ID for subscribe | `unknown_binding` |
| No candidate supplies the requested clock | `clock_mismatch` |
| Rate outside 1–1000 Hz or above every matching ceiling | `invalid_rate` |
| Compatible routes exist but none is ready | `binding_unavailable` |

When several compatible routes are unavailable the error reports the first
one's status. Discovery lists every reason. A watch reports its binding,
acquisition method, requested rate and clock for its entire lifetime.
A failure ends the affected subscription after its readers drain the buffer.
A new request resolves again.

### Hardware providers

Evaluate each binding separately. Report the path, connection, status, reason and any
known limits. Use `unknown` until checked, `unsupported` for a missing feature, `blocked` for a
temporary prerequisite and `available` when ready. Recheck permissions and resource ownership
at execution time. Discovery alone never grants write access.

Respect an explicit binding choice. Otherwise prefer an available binding that satisfies the
requested rate and timestamp requirements. Report the chosen binding. Never silently switch
sources during a capture or retry a write or invocation through another binding.

For example, [CMSIS-DAP] reports SWO UART, Manchester and streaming support separately.
The [probe-rs SWO interface][swo] alone cannot confirm a requested mode. Check the probe, target
trace hardware, board wiring and clock configuration. If wiring is unknown, say so. Do not
reconfigure trace hardware during discovery. Missing SWO does not prevent RTT or memory reads.

Report numeric limits separately from support. A successful watch at 50 Hz says nothing about
whether the same probe can sustain 1 kHz. Return the requested and measured rates and count gaps.

The proposed `verlet capabilities --json` output includes the same reason shown in the tree.
This entry applies only to UART mode.

```json
{
  "path": "debug.trace.swo",
  "connection": "probe-1",
  "status": "unsupported",
  "reason": "probe_mode_unsupported",
  "mode": "uart"
}
```

Start with a simulated target, then implement memory reads and symbol watches through probe-rs.
Keep SWO as a separate optional operation. Test that a probe without SWO can still watch RAM.

[CMSIS-DAP]: https://arm-software.github.io/CMSIS-DAP/latest/group__DAP__Info.html
[swo]: https://docs.rs/probe-rs/0.32.0/probe_rs/probe/struct.Probe.html#method.get_swo_interface
