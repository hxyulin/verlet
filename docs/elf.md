# Signal discovery from ELF and DWARF

Verlet discovers static data in an explicitly selected ELF file. Inspect
the type and bind one scalar to an SWD read or watch. Discovery runs on
the host with no probe connection, firmware code, RAM or USB traffic.
[Manual RAM declarations](guide.md#inspect-a-hardware-layout) remain available.

## A session from the command line

Run the offline examples with the [fixture](../crates/verlet-core/tests/fixtures/elf/app.elf).
The watch command assumes your own firmware contains the same Rust path.
Verify that the selected firmware matches the board before attaching.

```sh
ELF=crates/verlet-core/tests/fixtures/elf/app.elf
verlet --elf "$ELF" symbols GIMBAL
verlet --elf "$ELF" symbols --symbol 'app::control::GIMBAL' --json
verlet --elf "$ELF" --chip STM32H723VG symbols --symbol 'app::control::GIMBAL' --member 'motors[1].current'
verlet --elf "$FIRMWARE" --chip "$CHIP" --probe "$PROBE" \
  watch motor.current --symbol 'app::control::GIMBAL' --member 'motors[1].current' --rate 50 --count 5 --jsonl
```

- `symbols [QUERY]` searches source names, qualified names and linker names.
  Match substrings for browsing. Display the qualified name, type, address
  if known, source file and line, and any reason a binding is unavailable.
- `--symbol` resolves an exact qualified name. `--linkage` selects an exact raw
  name. `--symbol-id` selects one definition in this artifact. These options
  are mutually exclusive. A short name is exact only at global scope.
  Zero matches gives `unknown_symbol`. Multiple matches give `ambiguous_symbol`
  with candidate IDs and locations. Never pick the first or the only readable hit.
- `--member` walks the physical layout using field and index steps, for example
  `motors[1].current`. Omit it for a scalar root. Exact inspection lists child
  names, types, offsets and array bounds so the user can construct the next step.
  Keep the symbol argument intact, including spaces, templates and punctuation.
- In `watch motor.current`, `motor.current` is the user-chosen `CapabilityId`.
  `read` uses the same syntax. An ELF selection supplies the first ID.
  Additional IDs can use manual declarations in the same connection.
  `--select` projects one logical result and cannot change a memory address.
- Use `--as TYPE` to supply an interpretation even when debug types are
  missing. For an ELF read, give the final type explicitly with
  `--offset BYTES` or repeated `--deref BYTES`. These accept signed decimal
  or hexadecimal byte counts. Use the same options with an exact
  `symbols` query to inspect the plan offline.

For C++, quote the complete name even when it contains spaces. For example,
`verlet --elf "$ELF" symbols --symbol 'drive::Loop<float, 4>::state'`
inspects the static member. Searching for `state` alone may return several
template instantiations.

A search can succeed with no results. Narrow the substring if a search
exceeds 10,000 results (`elf_limit`). Exact inspection can show an unsupported
variable and explain why. Live commands reject unresolved requests before USB
enumeration or attachment. The [default attachment](probe-rs.md) uses MEM-AP.

## Compact member names

Use the bundled image to search for an angle, restrict the results to one
static and inspect the selected bytes by their physical path.

```sh
ELF=crates/verlet-core/tests/fixtures/elf/app.elf
verlet --elf "$ELF" symbols --members angle
verlet --elf "$ELF" symbols --members --symbol app::wrappers::MOUNT angle --json
verlet --elf "$ELF" symbols --members MOUNT.yaw.angle
verlet --elf "$ELF" symbols --symbol app::wrappers::MOUNT --member val.value.yaw.angle.__0
```

The first two searches include both axes. In that result set the yaw field has
three spellings.

| JSON field | Example | Use |
| --- | --- | --- |
| `full_path` | `app::wrappers::MOUNT.val.value.yaw.angle.__0` | Inspect the original layout |
| `display_path` | `MOUNT.yaw.angle` | Browse a static and its fields |
| `label` | `yaw.angle` | Distinguish rows in the current results |

Search matches both paths and the root's names. A single hit shows the
full spelling and definition ID. Use `--json` for those details on every hit.
Labels expand from the right, keeping indices with their fields. Identical
paths use enclosing scopes, then file and line, then definition identity.
Always bind by exact root and physical selectors. A label can change when
the result set changes.

For Rust, the renderer checks member layout and type information before
hiding storage inside `ConstStaticCell`, `StaticCell`, `UnsafeCell`, atomics,
`MaybeUninit` and `ManuallyDrop`. It also hides a sole tuple payload at
offset zero that occupies the whole record, allowing a zero-sized
`PhantomData` marker. Ordinary fields named `value`, cell flags and
multi-field tuples stay visible. These rules affect labels only.

Member search walks statics with known storage and lists scalar candidates.
It shows union alternatives with `union_steps`. The query also matches the
names of [enum tags and variants](#enums-and-options). A displayed `StaticCell`
payload may still be uninitialized. Search never follows pointers. It skips
arrays larger than 64 elements. Use exact `--member` inspection for these
arrays, unsupported layouts or explicit memory interpretations. Restrict
search to a root if it exceeds 65,536 visited nodes, 10,000 results or the
32 MiB text budget.

## Name resolution

Keep three identities separate. A **symbol ID** identifies one definition in
one file. A **qualified name** is the spelling people search for. A **capability
ID** identifies a signal across sessions and builds. Index each spelling to
a list of candidates. Neither an address nor a display string is a unique key.

Retain the original linkage bytes, source name, enclosing DWARF scopes,
compilation unit language, full demangled form and concise display form.
Use the defining unit and any referenced declaration to choose the language.
If those disagree, record the conflict. Keep source scopes for plain exported
names such as Rust `#[unsafe(no_mangle)]` statics. A plain C name passes through.

| Evidence | Display rule |
| --- | --- |
| Itanium C++ | Use [cpp_demangle](https://docs.rs/cpp_demangle/). Preserve namespaces, template arguments, local scopes and anonymous namespaces. |
| Rust v0 or legacy | Use [rustc-demangle](https://docs.rs/rustc-demangle/) and retain its full output. Use alternate formatting for the concise path. |
| Language unavailable | Show a unique successful rendering. If both parsers agree, show it with language unknown. If they differ, show both candidates and require exact linkage or symbol ID to bind. |
| Invalid encoding or unsupported mangling | Keep escaped bytes for display and a lossless hex representation for JSON. Allow selection by ID. Never index a lossy replacement string as identity. |

For known-language symbols, a failed demangle falls back to the qualified
DWARF source name or escaped raw name. A failed demangle alone does not
invalidate a proven type and location. Derive namespace trees from scopes
where available. Avoid splitting `::` inside generic arguments. The first
C++ ABI is Itanium, as used by the ARM ELF fixtures. MSVC/PDB is out of scope.

### Names in the ARM fixture

| Linkage | Concise display |
| --- | --- |
| `_ZN5drive8internal4gainE` | `drive::internal::gain` |
| `_RNvNtCs24DO2BXvqql_3app7control6GIMBAL` | `app::control::GIMBAL` |
| `_ZN3app6LEGACY17h0123456789abcdefE` | `app::LEGACY` |
| `C_COUNTER` | `C_COUNTER` as linkage, with the Rust module path available separately |

The prefix `_ZN` alone cannot distinguish C++ from legacy Rust. For example,
C++ renders `_ZN3foo17h0123456789abcdefE` as `foo::h0123456789abcdef`.
The concise Rust spelling is `foo`. Trying Rust first and always discarding
the suffix would hide a legitimate C++ identifier.

## Offline index

Enable the `elf` feature on `verlet-core` independently of `probe-rs`.
Use [object](https://docs.rs/object/latest/object/read/trait.ObjectSymbol.html)
for ELF and [gimli](https://docs.rs/gimli/latest/gimli/read/) for DWARF.
Keep parser types, borrowed sections and demanglers private. The CLI enables
both features. Applications can build an index without linking a probe driver.

1. Parse one immutable snapshot of an explicitly selected ELF. Record its
   content fingerprint, optional build ID, machine, endianness, address width
   and loadable ranges. Derive opaque symbol IDs from the fingerprint and
   defining debug section and offset, or the symbol table and index for an
   ELF-only entry. Reject IDs from another snapshot with `stale_symbol`.
2. Collect defined data objects, including local statics and zero-initialized
   storage. Retain section, address, size and linkage bytes. Use runtime virtual
   addresses. The fixture maps `.data` to `0x24000000` and stores its
   initialization bytes at `0x08001000`. Only the RAM address is a candidate.
   RAM functions can share a section with data. Check the ELF object kind
   and exclude functions, undefined imports, TLS and unallocated sections.
3. Index [DWARF 4 and 5](https://dwarfstd.org/dwarf5std.html) variable definitions
   and type references by section and offset. Resolve `DW_AT_specification`
   and `DW_AT_abstract_origin` across forward and cross-unit references. Prefer
   local attributes. Inherit missing names, linkage, declaration site and type.
   Follow the same references to recover function scopes for local statics.
   A declaration alone supplies no storage.
4. Accept a fixed [address or address index](https://docs.rs/gimli/latest/gimli/read/enum.Operation.html#variant.AddressIndex)
   with a resolved address table. In the first pass, reject dynamic locations,
   frame/register dependencies, pieces, dereferences, value expressions and
   location lists. Report optimized-out variables without inventing storage.
5. Match a static definition to a unique data object at its address. Check
   its size, allocated section and load range. If a symbol table is present,
   an unrelated object at that address cannot establish storage.

### How the index reconciles definitions

Prefer exact linkage. Without linkage, a nonlocal variable can match its
plain name. The index recognizes numeric `.llvm.` and `.lto_priv.` suffixes,
scoped C++ internal names and compiler spellings for C local statics such
as `filter.state` and `state.0`. A local static cannot claim a global object
by its short name. Both the original debug linkage and the suffixed ELF
linkage work with `--linkage`. Equal candidates remain a conflict.

The linker can discard a variable while leaving a debug entry at address
zero. On the H7, zero can also name real ITCM. At zero or a reserved
end-of-address-space marker, require an exact object name, address and
extent even if the chip map says the word is readable.

Multiple compilation units can describe the same C++ inline or template
static. The index combines descriptions only when they refer to one
nonlocal ELF object and agree on identity and type layout. It compares
fields, offsets, encodings and bounds. A disagreement blocks all claims.
Aliases, separate local definitions and dynamic locations stay separate.

A DWARF-only definition with a fixed address, complete type and allocated
storage can be used when the symbol table is absent. A symbol-only ELF
supports name and address browsing. A four-byte symbol cannot establish
whether its contents are an integer, a pointer or a float. Report
`missing_debug_info` for inferred resolution. An explicit `--as` supplies
the interpretation of a linked object. Never infer it from object size.

Index roots once and decode referenced types on demand. Bound decompression,
entry counts, reference depth, string output and array expansion. Detect cycles,
check arithmetic and reject out-of-file data. Isolate unsupported entries
with diagnostics. A corrupt file or exhausted global budget fails the load.
Do not fetch external debug files or execute target expressions.

## From a definition to a signal

The Rust API separates lookup, inspection and resolution.

| Call | Result |
| --- | --- |
| `ElfIndex::open(path)` | An owned, immutable index with searchable roots and artifact identity |
| `index.resolve(SymbolQuery)` | One definition with a typed `SymbolId`, names, layout reference and origin |
| `index.inspect(id, selectors)` | Type, address, direct children, enum alternatives, payload guards and any obstacle to an SWD read |
| `index.search_members(root_id, query)` | Scalar candidates with exact selectors and compact paths. Pass `None` for all roots |
| `Member::labels(&rows)` | Short labels in result order |
| `index.resolve_leaf(id, selectors)` | An unguarded scalar at a fixed address, or a diagnostic |
| `index.resolve_read(id, selectors, running_build_id, as_type)` | A `MemoryRead` with the inferred type and any variant guards, or an explicit view of unguarded storage |

`SymbolQuery` has three variants, `Qualified`, `Linkage` and `Id`. Keep
substring search separate from resolution. Store query strings and raw name
bytes in their respective variants. Use a typed `SymbolId` in the third.
Persist the query, member path and expected type for a saved watch. An
ID-only selection must be made again when the artifact changes.

With both features, `ProbeMemory::new(chip)?.bind_elf(target, id, &leaf,
running_build_id, unit, rate_hz)` creates a `ProbeLayout`. Supply `None` for
an unknown running build ID. An independently known ID must match the
ELF build ID when both exist. A read-only layout takes `None` for the rate.

Keep selectors typed as field names and array indices. Follow typedefs and
qualifiers. For records use the declared constant member offsets. For fixed
arrays require known bounds and stride. Check every step against its enclosing
extent and check the final address for overflow. Unsupported siblings do not
invalidate a provable leaf. Never assume Rust declaration order, unwrap a
wrapper by name, follow a pointer implicitly or guess a union member. Select an
enum variant only through the tag values that the compiler recorded.

In the checked-in Rust fixture, `GIMBAL` starts at `0x24000000`. Each motor
occupies eight bytes. Its current starts four bytes into the record, so
`motors[1].current` lives at `0x2400000c`.

### Explicit union members

Inspect a union to list its member names and types. Use the ordinary
`--member` option to choose how to interpret the bytes. For example,

```sh
verlet --elf "$ELF" symbols --symbol choice
verlet --elf "$ELF" symbols --symbol choice --member gain --json
verlet --elf "$ELF" symbols --symbol app::CELL --member value.value
```

`choice.gain` and `choice.bits` share an address. Only `gain` has type
`float`. The Rust `CELL` example selects the `value` arm of
`MaybeUninit<f32>`, then the `value` field of `ManuallyDrop<f32>`.
The path comes from this build's DWARF. Verlet never selects an arm
automatically or claims that the firmware initialized it.

A union member without a declared location starts at offset zero.
An explicit dynamic offset remains unsupported. JSON inspection and
live `origin` metadata include `union_steps` when the path crosses a
union. These are zero-based positions in `member`. Both examples above
report `[0]`. A read returns the bits under that interpretation even if
the firmware currently uses a different member.

### Enums and options

A fieldless C, C++ or Rust enum is a scalar with the width and sign of its
declared integer type. Inspection lists each name and exact tag.

A Rust enum with payloads has a stored tag and one or more variants. Its
members are `@tag` and the variant names. `@tag` cannot collide with a source
identifier and needs no shell quoting. `Option<T>` follows the same rules.

```sh
ENUMS=crates/verlet-core/tests/fixtures/elf/enums/enums.elf
verlet --elf "$ENUMS" symbols --members Velocity
verlet --elf "$ENUMS" symbols --symbol commands::MODE
verlet --elf "$ENUMS" symbols --symbol commands::SETPOINT --member @tag --json
verlet --elf "$ENUMS" symbols --symbol commands::AXIS --member command.Velocity.target
```

| Static | Stored tag | Alternatives |
| --- | --- | --- |
| `SETPOINT: Option<f32>` | `u32` beside the payload | `0` is `None`, `1` is `Some` |
| `PENDING: Option<Mode>` | `u8` shared with the payload | `255` is `None`, any other tag is `Some` |
| `TICKET: Option<NonZeroU32>` | `u32` shared with the payload | `0` is `None`, any other tag is `Some` |

These numbers come from the fixture's DWARF. The compiler can choose others in
the next build. Verlet reads them from each image and never derives them from
the type name.

**A tag is a plain scalar read.** Select `@tag` or a fieldless enum with
`read` or `watch`. Samples carry the raw integer. The `origin` metadata lists
the `alternatives` that name it, in the stream header and in MCAP recordings.
An explicit `--as` omits them. A tag without a matching alternative is unknown
to this build and keeps its value. One C tag can have several names.

**`None` is a sample.** Reading the `@tag` of an empty `SETPOINT` returns `0`.
A gap means that Verlet has no observation. Neither replaces the other.

**A payload is conditional.** Select the scalar under the desired variant.
For example, `SETPOINT.Some.__0` has a value only when `SETPOINT.@tag` is
`1`. The [guard mode](#guarded-reads) tells you how Verlet checks the tag.
An inactive payload produces a gap. The watch resumes when the arm is active.

Use the inferred type for these reads. Verlet rejects `--as`, `--offset`,
`--deref` and RAM edits on a guarded path. To inspect raw storage regardless
of the variant, select the enum itself and supply `--as`. A path through
an enum's only possible variant has no guard.

| JSON field | Content |
| --- | --- |
| `type.encoding` | `enum` for a scalar with a `signed` flag, `variants` for an enum with payloads |
| `alternatives` | Each `name` with one `tag`, or `except` with the tags that belong to the other variants |
| `guard_mode` | `single_word` or `best_effort` for supported conditional reads, also saved in the recording origin |
| `guards` | One entry per guarded step, outermost first, with the variant's name and condition, the `step` in `member`, and the tag's `address` and `type` |

Tags stored in 64 bits use decimal strings. Narrower tags use numbers. An
`except` list is the compiler's default case. It also covers bit patterns that
the source language never produces, so `Some` is no proof of a valid payload.

The Rust API returns `alternatives` and `guards` from `ElfIndex::inspect`.
`Inspection::matching(stored)` names a tag and yields nothing if it is unknown.
`elf::TAG` holds the `@tag` spelling.

Verlet reports `unsupported_type` or `conflicting_evidence` and lists no
alternatives in these cases.

- The enum describes several variants without a stored tag. Rust does this if
  all but one variant are impossible, as in `Result<f32, Never>`.
- A variant uses a list of tag ranges, a tag wider than 64 bits or a
  nested variant part.
- Two variants claim one tag, a tag does not fit its type, or a shortened
  signed tag has no known sign rule for its language.
- The enum has more than 4,096 alternatives.

A 64-bit tag can be inspected but not sampled. A forward-declared C++ enum
without a recorded underlying type is `untyped`. Enum bit fields are unsupported.

### Live binding

A live binding requires a linked little-endian ARM32 executable.
Verlet infers `f32`, signed and unsigned 8-, 16- and 32-bit integers,
single-byte booleans and [enum tags](#enums-and-options) of those widths. A `u64` needs a separate multiword sampling policy.

An explicit type reinterprets the bytes. It never converts the value.
For example, `--symbol choice --member bits --as f32` reads the float
representation of an unsigned field. A signed static offset changes the
address before any pointer loads. Explicit views can extend beyond the
selected object's extent. They still require valid linked storage for the
base and a valid path for named members. The [probe reader](probe-rs.md#memory-reads)
checks alignment and RAM for the resulting transfers.

For a pointer chain, offline RAM status covers only the first pointer slot.
The worker resolves each destination at acquisition time. The origin reports
`pointer_address` and `deref_offsets` instead of claiming a fixed final address.

DWARF supplies no general engineering unit or sampling limit. Make the unit
optional in the internal memory plan, preserve the existing `F32Signal` API,
and accept an explicit `--unit` annotation. Leave unknown units absent. A read
request creates only a read route. A watch request opts into polling at its
requested rate within Verlet's existing bounds. Keep that request distinct
from a firmware-advertised maximum. Do not infer writes or invocations.

Only the resolved declaration and validated read plan enter the
[managed worker](runtime.md#probe-io). The index stays on the host. Resolving
the same signal for multiple clients must yield one compatible subscription
and one acquisition per deadline. Parsing, demangling and field traversal never
run on the acquisition path.

## Guarded reads

Verlet chooses the mode from the ELF layout. Each tag must be a naturally
aligned integer of 8, 16 or 32 bits. The probe checks the containing RAM
word of every tag and the payload before opening the device. A wide or
misaligned tag, or more than eight enclosing conditions, leaves the payload
available for inspection with status `guarded_payload`.

| Mode | Probe transfers | Example |
| --- | --- | --- |
| `single_word` | Decode every condition and the payload from the same aligned word. | `PENDING.Some.__0` |
| `best_effort` | Check the tags from outermost to innermost, read the payload batch, then check the tag words in reverse order. | `SETPOINT.Some.__0` |

Fields due together with identical conditions share checks within each
[bounded batch](runtime.md#probe-io). The worker reads each distinct tag word
once per check, compares only the tag lanes and discards the batch if a code
changes, even when both values select the same variant. A retry starts with
fresh checks. A false condition stops the read before further transfers.

A one-shot read returns `sample_gap`. A watch emits a source gap with reason
`inactive_variant` for a false condition or `variant_changed` for a change
during the batch. Plot the enclosing `@tag` alongside the payload to see
which variant replaced it.

Matching tags cannot rule out a change away and back or an update within
the same variant. Use a firmware snapshot when coherence matters. A tag
check cannot authorize a later debugger store.

## Artifact matching and output

Prefer explicit `.verlet` descriptions for IDs, roles, units and operation
exposure. Keep [inferred memory signals](capabilities.md#where-declarations-come-from)
separate unless a declaration explicitly links them and the schemas agree.
Name similarity cannot merge capabilities or override runtime permissions.

- Offline inspection and legacy SWD images report `unverified`. The file
  fingerprint identifies the host artifact only.
- The [SDK identity block](firmware-identity.md) requires a live heartbeat
  and matching build ID. A missing or stalled block gives `identity_unavailable`.
  Successful attachment reports `verified`.
  Re-resolve the saved name, field path and expected type after each build.
- **Mismatch.** Refuse the ELF-derived binding with `artifact_mismatch`.
  Continue to expose unrelated runtime capabilities. A changed type or
  ambiguous saved selection requires the user to select again.

For `symbols --json`, return an object containing `artifact`, `symbols` and
`diagnostics`. Each result includes its ID, raw linkage, demangled name, source
location when known, exact type, address as a hex string, size and resolution
status. Records, unions, enums with payloads and arrays awaiting a selection
report `member_required`. Distinguish `untyped`, `dynamic_location`, `conflicting_evidence`,
`unsupported_type` and `outside_ram`. Without a chip, report RAM as unchecked.

For ELF-derived reads and watches, include optional `origin` metadata on the
read object or existing JSON Lines stream header. Record artifact identity,
match state, symbol ID, readable name, member steps and address. The
`full_path` and `display_path` strings travel with this origin into MCAP. Preserve
the schema, stream and clock header order. Samples and gaps stay unchanged.
Memory origins mark the source as `manual` or `elf` and record the chosen
type, whether it was explicit, any static offset and the declared type
when known. Mock observations have no memory origin.

## Verification

The [ARM fixture sources](../crates/verlet-core/tests/fixtures/elf) cover
C, C++ and Rust. Tests read the checked-in image. To rebuild it, run
`sh generate.sh` in that directory with Clang and Rust's
`thumbv7em-none-eabihf` target installed. The Rust source exports one
legacy spelling explicitly so generation works on stable Rust.

The [enum fixture](../crates/verlet-core/tests/fixtures/elf/enums) builds
separately with the same tools and its own `generate.sh`.

The [linked fixture](../crates/verlet-core/tests/fixtures/elf/linked) uses
Arm GNU Toolchain 15.3. Run `sh generate.sh` there to regenerate it.
The linker emits an expected RWX warning because the test deliberately
places a function in the same section as data objects.

```sh
cargo test -p verlet-core --features elf
cargo test --workspace --all-features
```

The index accepts at most 256 MiB each for the file and decompressed
DWARF sections, one million debug entries and one million ELF symbols.
It limits reference and selector depth to 128 and an expanded record to
4,096 children. A fixed array needs one zero-based subrange per array type.
Bit fields and dynamic locations cannot supply an
inferred live scalar. Pointer traversal requires explicit steps. The index does not evaluate location lists or load split debug files.

Physical validation remains open. Compare a known word with the manual
route from the same firmware build and run the
[attachment checks](probe-rs.md#acceptance-checks) before drawing conclusions
about live control loops.
