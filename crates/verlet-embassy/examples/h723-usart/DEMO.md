# DM-MC02 desktop test

Use a bare DM-MC02 with its 24 MHz crystal, STM32H723VG and SWD probe.
Disconnect motors and external CAN devices. The image runs a motor model
in RAM and puts FDCAN1 in internal loopback. USART1 uses PA9 and PA10.
You can run the SWD checks without a CAN or UART cable.

## Build and preview

From this directory with `thumbv7em-none-eabihf` installed, run

```sh
cargo build --release --locked --features demo --bin dm-mc02-demo
elf="$PWD/target/thumbv7em-none-eabihf/release/dm-mc02-demo"
probe-rs list
verlet --chip STM32H723VG --elf "$elf" capabilities --check
verlet board flash --chip STM32H723VG --elf "$elf" --dry-run
```

In the desktop app, choose **Build** and this folder. Select Cargo,
**dm-mc02-demo**, feature **demo** and **Release**. The other binary
`dm-mc02-can` is for an external bus. The **Build** action should select
the resulting ELF and leave the board alone.

## Flash with probe-rs

The image starts at **0x08000000**. Flashing erases the first 128 KiB sector,
including any bootloader or settings there. Back up anything you need.
Release the probe from Verlet and other tools. Copy the exact DM-MC02
probe selector from `probe-rs list`. If necessary, reduce both speeds to
1000 kHz.

```sh
probe='VID:PID:SERIAL'
probe-rs download --chip STM32H723VG --probe "$probe" --protocol swd \
  --speed 4000 --non-interactive --verify "$elf" &&
probe-rs reset --chip STM32H723VG --probe "$probe" --protocol swd \
  --speed 4000 --non-interactive
```

To test Verlet's own flasher, choose the same ELF and review the sectors
in Board tools. Use one flasher at a time. Keep the exact ELF you flashed.
A rebuild in a different directory can change its identity. If you replaced
the file while the Connect dialog was open, click **Reload ELF**.

Before connecting, check that the demo has started. Run this twice and
check that the count increases.

```sh
verlet --chip STM32H723VG --probe "$probe" --elf "$elf" read loop.ticks
```

If flash verification passes but the identity is unavailable, check
`verlet --chip STM32H723VG --probe "$probe" inspect register FDCAN1.CCCR`.
If `INIT` stays at 1, the demo can stall before the first control tick.
Keep the loopback clock on PLL2_Q at 64 MHz. We reproduced this stall on
the DM-MC02 with FDCAN1 clocked directly from the 24 MHz crystal.

## Acceptance checks

1. **Connect.** Select SWD, STM32H723VG and the flashed ELF. Enable RTT.
   Check that the firmware matches, `bench.boot_valid` is true and
   `loop.ticks` advances by about 1000 each second. A failed boot ID
   leaves tuning read-only. Check the probe diagnostics for skipped polls.
2. **Plot.** Overlay `motor.state.speed` and `motor.state.command` at 100 Hz.
   The command starts at 10 rad/s. Speed starts from rest every 1.5 seconds
   and peaks near 11.5 rad/s. Subtract speed from command in a formula and
   compare it with `motor.state.error`. Expect some skew between SWD polls.
   Freeze, inspect the peak with cursors and return to Live.
3. **Analyze.** Plot `bench.wave` at 100 Hz. Set a rising trigger at zero.
   The triangle runs from −1 to 1 with a 200 ms period. Expect a 5 Hz
   fundamental. Add `motor.phase` to States and look for Rising, OnTarget
   and AboveTarget. In Symbols expand `PERIOD_BINS`. Its four counters
   cover intervals below 950, 950–1050, 1051–1499 and at least 1500 µs.
   The last is also available as `loop.long_intervals`.
4. **Tune.** Save the three parameters as a set. Apply `motor.config.kp`
   from 0.5 to 1.5. Compare the next rise and peak. Check that 6 is out
   of range, change `motor.config.target` to 5 and restore the set.
   The defaults are 0.5, 10 and 10 for kp, ki and target. A reset also
   restores them. A mid-run change sets `motor.state.gains_changed`
   until the next trial.
5. **Console.** Select RTT 0 for text, 1 for defmt with the matching ELF,
   or 2 for raw little-endian u32 ticks. Each writes four times per second.
   Stop the reader before switching channels. If a channel fills, its
   output drops until a reader catches up.
6. **CAN.** Open `chassis.can`. The last 32 loopback frames alternate
   between standard ID 0x5A1 with eight bytes and extended ID 0x18FF005A
   with 16 bytes and bit rate switching. At 20 frames/s the ring wraps
   every 1.6 s. Check that `bench.queued`, `chassis.can_rx.frames` and
   `control.frames` advance together. Inspect FDCAN1 and USART1 in
   Peripherals. This tests the controller and observer only. It cannot
   validate a transceiver, wiring or the USB adapter.
7. **Record and recover.** Save two MCAPs during gain changes, replay
   both and restore a saved workspace. Repeat with a shared daemon
   session and a second CLI or MCP watch. Stop the recording, reset
   from Board tools and check reconnect, old parameter drafts and the
   new boot identity. Check that no gain is reapplied automatically.

The probe exposes `task.control.polls`, `task.control.max_us` and
`task.control.misses`. For the full task timeline connect a 3.3 V serial
adapter to USART1 at 921600 baud, 8N1, and use the Verlet serial runtime.
This port serves the loop and UART counters plus task events. The SWD
parameter interface and RTT remain on the probe.
