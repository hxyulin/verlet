# STM32H723VG SWD bench

This standalone image targets OmniCtrl 2 Pro with its LDO supply and reset
64 MHz HSI clock. It leaves GPIO, motor outputs, CAN, heaters and USB alone.
The linker limits the image to the first 128 KiB of internal flash. Downloading
erases that sector. Back up the board first and select the H723's probe by
serial number.

Run from this directory with the repository toolchain and the
`thumbv7em-none-eabihf` target installed. Set `PROBE` to the exact
`VID:PID:serial` from `probe-rs list`.

```sh
cargo build --release --locked
ELF=$PWD/target/thumbv7em-none-eabihf/release/h723
probe-rs download --chip STM32H723VG --probe "${PROBE:?}" --protocol swd \
  --speed 1000 --non-interactive --verify "$ELF"
probe-rs reset --chip STM32H723VG --probe "$PROBE" --protocol swd \
  --speed 1000 --non-interactive
```

Use this exact ELF. Verlet reports firmware identity as unverified.

```sh
cd ../../../..
cargo build --locked -p verlet-cli
bench() {
  target/debug/verlet --elf "$ELF" --probe "$PROBE" --chip STM32H723VG \
    --speed-khz 1000 --attach mem-ap "$@"
}
target/debug/verlet --elf "$ELF" --chip STM32H723VG capabilities --check
target/debug/verlet --elf "$ELF" --chip STM32H723VG symbols --members h723::
bench read bench.signed --linkage verlet.bench.signed --member __0.value
bench watch bench.wave --linkage verlet.bench.wave --member __0.value --rate 20 --count 45
bench record bench.wave --linkage verlet.bench.wave --member __0.value \
  --rate 50 --count 150 -o wave.mcap
target/debug/verlet replay wave.mcap --instant
```

TIM2 counts microseconds through debug halts. Each 1 ms update advances
`heartbeat` once, even when late. `missed` counts skipped periods and
`max_gap_us` tracks the longest interval between updates. Sample both after
reset for a baseline. Bracket a separate `--attach debug` read with MEM-AP
reads to include any pause on close. The counters cannot rule out short stalls.

The DTCM mirrors also expose `signed` (−1234), `reference` (12.5), `dcache`
(true), a triangle `wave` from −1 to 1 and a `state` code from 0 to 3.
One cycle takes 2,000 updates. Compare `heartbeat` with `--symbol h723::CACHED`
and `--symbol h723::CLEANED`, both with `--member value.__0.value`. These AXI
SRAM words occupy separate cache lines. Firmware cleans only the second
line after each store. Reads are sequential, so expect different counts.

## SDK signals and a writable gain

The image shows each declaration form. `capabilities --check` above lists
12 IDs and exits 0 when every declared operation resolves in this ELF.

| Form | IDs | Storage |
| --- | --- | --- |
| `watch!` | `heartbeat`, `wave`, `scaled`, `state`, `max_gap_us`, `missed` | One DTCM slot per line, stored on each update |
| `signals!` | `cached`, `cleaned` | The existing AXI words, with their cache behavior |
| `capabilities!` | `signed`, `reference`, `dcache` | One DTCM slot, bound to `read` only |
| `swd_parameters!` | `gain` | A DTCM slot and one mailbox |

Without a symbol selection the same commands address the SDK IDs.
`bench.scaled` is `bench.gain` times `bench.wave`. The gain starts at 1 and
accepts 0 through 2, so `wave` itself never changes.

```sh
bench read bench.cleaned --json
bench watch bench.scaled --rate 20 --count 45
bench read bench.gain --json
bench write bench.gain 0.5 --expect 1 --json
```

Firmware decides the write at the start of the next 1 ms update and
installs it through the `service` callback. A value outside the range comes
back rejected and changes nothing. The gain returns to 1 after a reset.
The offline catalog check ran on this image. The SDK commands in this
section have not been run on the board.

## Boot identity

`cargo build --release --locked --features identity` links the build ID
note and replaces the mailbox with the boot-checked one. Verlet then
[checks the running build and boot](../../../../docs/firmware-identity.md)
before it exposes any route from this ELF, including the `--linkage` reads
above. The default image leaves the feature off for that reason.

The boot ID is two words from the hardware random number generator on its
reset HSI48 clock. If the generator reports an error or delivers nothing
within a bounded wait, firmware publishes zero. The gain then stays
readable and every write is rejected. This variant builds and passes the
catalog check. It has not run on hardware, so the generator setup and the
host's identity check against this board are untested.
