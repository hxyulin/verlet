# verlet-chip

Offline descriptions of a microcontroller's peripherals for the Verlet host
tools. A description lists instances, the pins each signal can use with
their alternate functions, DMA requests, interrupts, and register layouts
with fields and named values.

The crate performs no I/O. It depends on neither `verlet-core` nor a probe
driver, so browsing cannot reach a device. A description says what a part
offers. It does not say how a board is wired or what a firmware build
configured, and it grants no access to memory. The `access` of a register
is the annotation from the source. It does not describe side effects. On
the STM32H723VG, `USART1.ISR` and `USART1.RDR` are both `read`, and reading
`RDR` takes the received byte from the driver.

```sh
cargo run -- --chip STM32H723VG peripherals
cargo run -- --chip STM32H723VG peripherals USART1
cargo run -- --chip STM32H723VG peripherals USART1 --register CR2
cargo run -- --chip STM32H723VG peripherals --search PA9
```

```rust
let chip = verlet_chip::Description::builtin("STM32H723VG")?;
let usart = chip.peripheral("USART1")?;
for register in chip.registers(usart)? {
    println!("{:#05x} {}", register.offset, register.label());
}
```

Opening a description parses the instance index. A register layout is
parsed when one of its instances is first expanded and is shared by every
instance of that kind and version. Search returns pages of 64 rows.

## Built-in parts

| Part | Source | Instances | Layouts |
| --- | --- | ---: | ---: |
| STM32H723VG | `stm32-metapac` 21.0.0 | 113 | 49 |

Only the exact part name matches. A related part never substitutes.

## Where the data comes from

[data/stm32h723vg.jsonl](data/stm32h723vg.jsonl) is converted from the
metadata that the published `stm32-metapac` 21.0.0 crate exports for the
`stm32h723vg` feature. That is the release the
[H723 examples](../verlet-embassy/examples/h723-usart) build with. The
crate is licensed MIT OR Apache-2.0 and generated from
[stm32-data](https://github.com/embassy-rs/stm32-data), which lists its own
[data sources](https://github.com/embassy-rs/stm32-data#data-sources).
Review those before bundling descriptions of more parts.

The description records the package name, version and registry checksum
from the [generator's lockfile](generator/Cargo.lock). A test compares that
checksum with the lockfile of the example. `Description::digest` returns
the SHA-256 of the description itself.

Regenerate from the repository root. The generator is a separate package
so that host builds never download the PAC. The first run fetches the
pinned crate from crates.io. Nothing is downloaded at run time.

```sh
cargo run --locked --manifest-path crates/verlet-chip/generator/Cargo.toml \
  --features stm32h723vg > crates/verlet-chip/data/stm32h723vg.jsonl
```

The output is deterministic. An unchanged file after this command shows
that the description still matches the pinned release.

The PAC spells registers and fields as Rust identifiers. The generator
restores upper case, so `isr` becomes `ISR` and `rxne` becomes `RXNE`.
Block, fieldset and enum type names keep the PAC spelling, such as
`Usart`. Named values keep the spelling of the source.

## Format

Version 1 is JSON Lines. The first line is the index: `format`, `chip`,
`family`, `line`, `source`, `interrupts` by name, `peripherals` and the
ordered `layouts` keys. Each following line is one layout, `kind/version`,
in that order, with its `blocks`, `fieldsets` and `enums`. Absent values
are omitted. A block or fieldset with `extends` inherits its parent's
items, and a child replaces an item of the same name.

## Limits

- One part. There is no flag to load another description yet.
- The description omits clocks, reset and enable bits, triggers, memory
  regions, packages and the DMA channel list.
- Arrays are shown as an element count with a stride or offsets. They are
  not expanded into one row per element.
- Search matches names only. Descriptions are not searched.
- Nothing here reads a register, and no value is ever shown.
