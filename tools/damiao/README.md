# Damiao USB2FDCAN helper

Verlet uses the [DM Device SDK 1.1.0](https://github.com/dmBots/dm-device-sdk/tree/36a8b3971dc35608701d128f353a32cad3ee6cdb/C%26C%2B%2B/lib/v1.1.0)
for the single-channel USB2FDCAN on its factory firmware. Obtain the SDK
separately. Keep the library on the machine connected to USB. The Rust CLI
launches this helper to isolate the SDK's packed C++ structures and callbacks.

## Install on the USB host

Build the CLI from the repository root with `cargo build --locked -p verlet-cli`.
Set `SDK` to the absolute path of the SDK's `C&C++/lib/v1.1.0` directory.
For an Apple silicon Mac, run the following from the Verlet root.

```sh
dest="$HOME/.local/lib/verlet/damiao"
mkdir -p "$dest"
install -m 755 "$SDK/macos/arm64/libdm_device.dylib" "$dest/"
c++ -std=c++17 -O2 -I"$SDK" tools/damiao/driver.cpp \
  -L"$dest" -ldm_device -Wl,-rpath,@loader_path -o "$dest/verlet-damiao"
target/debug/verlet can adapters --json
```

On Linux use the corresponding architecture under `linux/`, install
`libdm_device.so`, and link with `-pthread -Wl,-rpath,'$ORIGIN'`.
On Windows build a C++17 console executable against the matching import
library and keep its DLL beside the executable. Set `VERLET_DAMIAO_HELPER`
on the USB host to select a different trusted helper executable. Only
Apple silicon macOS has had a physical adapter test.

## Driver contract

Run [capture and replay](../../docs/can.md#damiao-usb2fdcan) through the CLI.
One helper owns one SDK context. The driver accepts a single matching
device. SDK 1.1.0 prints the serial in its inventory. An unknown inventory
format or ambiguous selection fails before channel enable. Discovery can
reopen the device twice if the SDK returns empty firmware or timing data.

The helper accepts one request on stdin. It checks the rates before
enabling channel zero and again after enabling. It never sets timing.
Only [bench-send](../../docs/can.md#isolated-classic-can-bench) can transmit.
That request repeats the exact serial and selects a fixed pattern. The helper
checks for unexpected traffic for 200 ms and submits one Classic frame at a
time. It waits at most 750 ms for the matching send callback before giving up.
It spaces submissions by at least 20 ms. Capture uses a separate request. It disables the channel on expiry,
interruption or stdin closure. The host treats a missing completion line
or abnormal process exit as a failed capture. Check the command's exit
status even if a partial MCAP is readable.

Callbacks copy into a 2,048-entry queue. Only the helper's main thread
writes to stdout. The next accepted entry carries the number of skipped
callbacks. Shutdown drains pending entries and reports trailing loss.
The Rust ring has independent display and recording cursors. The SDK's
send completions contribute to the summary only.

## Hardware-free callback test

Compile the real helper with the [scripted callbacks](tests/burst.cpp)
and the SDK header. This test links no vendor library and opens no USB
device. Run in a temporary directory with `ROOT` set to the Verlet root.

```sh
c++ -std=c++17 -pthread -I"$SDK" "$ROOT/tools/damiao/driver.cpp" \
  "$ROOT/tools/damiao/tests/burst.cpp" -o burst
VERLET_DAMIAO_HELPER="$PWD/burst" "$ROOT/target/debug/verlet" can dump \
  damiao:0123456789ABCDEF0123456789ABCDEF --read-only --bitrate 1000000 \
  --data-bitrate 2000000 --duration-ms 100 --jsonl -o burst.mcap > live.jsonl
"$ROOT/target/debug/verlet" can replay burst.mcap --jsonl > replay.jsonl
```

Expect 2,048 received FD frames, 12 backend drops, one echo, one send
completion and one error. The last three callbacks run during shutdown.
Compare the events after removing the first line from both files and
the summary from the live output.

For the bench path, use the same scripted helper. It checks the identifier,
width, format, length and bytes for run `0x123456`. No device is involved.

```sh
export VERLET_DAMIAO_HELPER="$PWD/burst"
adapter=damiao:0123456789ABCDEF0123456789ABCDEF
DM_TEST_TX=challenge "$ROOT/target/debug/verlet" can bench-send "$adapter" --run-id 1193046 --yes --json
DM_TEST_TX=vectors "$ROOT/target/debug/verlet" can bench-send "$adapter" --run-id 1193046 --yes --vectors --json
```

With the challenge command, each of `DM_TEST_TX=refused`, `missing`,
`wrong` and `error` must fail with `can_transmission_incomplete`.
