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
