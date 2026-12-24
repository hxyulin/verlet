# RXUI upgrade measurements

Verlet compared crates.io RXUI 0.2.0-alpha with
[6514bcc](https://github.com/hxyulin/rxui/commit/6514bccb0fa177c7da417af55165754ee6e6fc98)
on an Apple M5 Max with 128 GiB of memory. The change includes wgpu 30.0.2
to 31.0.1 and Taffy 0.15.1 to 0.17.0. These results cover the whole change.
Both versions include the same in-progress Verlet features. The new desktop
also uses RXUI's new menu, keymap, focus and window sizing APIs.

## Chart performance

The replay benchmark uses a 1440 × 1000 offscreen Metal target. Four charts
show two traces each. Each trace has 10,000 samples at 1 kHz, of which
about 5,000 are visible before zooming. Each workload warms up for 60 frames
and measures 300. We alternated release binaries and took the median of
three runs per version. The frame timer covers input, view construction,
layout, painting and submission. It stops before waiting for the GPU.

| Workload | Old median ms | Git median ms | Old p95 ms | Git p95 ms | Old allocations/frame | Git allocations/frame |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Replay | 2.550 | 1.994 | 2.712 | 2.176 | 3,769 | 3,405 |
| Zoom | 1.907 | 1.438 | 2.476 | 1.926 | 3,082 | 2,772 |
| Move crosshair | 1.868 | 1.493 | 2.165 | 1.940 | 5,080 | 6,704 |
| Rebuild the same view | 1.454 | 1.012 | 1.678 | 1.097 | 1,786 | 1,652 |
| Force a redraw | 1.133 | 0.700 | 1.349 | 0.751 | 315 | 181 |

Replay paint and submit fell from 1.604 to 1.023 ms per frame. The time
spent waiting for the GPU went from 1.013 to 0.905 ms. This wait measures
queue completion from the CPU. It cannot isolate shader execution time.
Verlet still draws lines with `draw_lines`. Testing RXUI's retained
`Trace` API would be a separate experiment.

**Hover is the main regression.** Moving the crosshair raised allocations
by 32% and requested bytes from 1,092 to 1,135 KiB per frame. The part of
preparation outside the view rose from 0.304 to 0.442 ms. Painting more
than offset this cost. Profile the readout and text layout before changing
how the chart draws. Allocation totals count requests across threads,
including reallocations. They do not measure retained memory.

## Live desktop and resources

The second benchmark refreshes the 1280 × 820 desktop with two live
simulated signals at a target cadence of 60 frames per second. It reads
the rendered pixels back to the CPU each frame. After 30 warmup frames
it measures 300 frames. The screen was locked, so we could not measure
window presentation, input-to-display latency or idle window power.

| Median across three runs | Old | Git |
| --- | ---: | ---: |
| Chart suite CPU time, user and system | 4.09 s | 2.88 s |
| Chart suite instructions retired | 73.3 billion | 62.8 billion |
| Chart suite peak RSS | 129.5 MiB | 124.3 MiB |
| Chart suite peak physical footprint | 408.2 MiB | 398.1 MiB |
| Live desktop peak RSS | 118.9 MiB | 112.4 MiB |
| Live desktop peak physical footprint | 379.0 MiB | 371.3 MiB |
| GPU setup, system fonts and first desktop readback | 74.8 ms | 122.0 ms |

The first readback ranged from 75 to 120 ms before and 86 to 128 ms
after. Check startup on an unlocked desktop before treating that increase
as a launch regression. Live frame medians ranged from 5.29 to 5.31 ms
before and 2.39 to 5.31 ms after. The ranges overlap. The live test is
too variable to predict a frame rate gain. Neither short run tests for leaks.

## Builds and downloads

| Measurement | Old | Git |
| --- | ---: | ---: |
| Release rebuild of the three RXUI crates, verlet-ui and desktop | 30.06 s | 26.91 s |
| RXUI crate alone in that build, Cargo timings | 4.85 s | 9.25 s |
| Desktop binary rebuild with dependencies warm | 12.42 s | 12.05 s |
| Unchanged desktop build | 0.43 s | 0.45 s |
| Desktop executable, bytes | 45,851,888 | 46,930,992 |
| WebAssembly after wasm-bindgen, bytes | 9,224,153 | 9,063,428 |
| WebAssembly gzip level 6, bytes | 2,979,165 | 3,030,780 |
| Generated JavaScript before license text, bytes | 102,933 | 106,389 |

These are single local timings with cached dependencies. The five-package
rebuild used a release profile with 14 codegen units for those packages
to force recompilation without clearing caches. The baseline overlapped
a test build. Individual packages can compile in parallel. Treat the
compile times as directional. The first upgrade build took 26.83 s for
desktop and 20.69 s for web with a different mix of cache hits. Neither
is a clean CI build. Sizes use the normal release profile, the desktop
mock feature and wasm-bindgen 0.2.129. The gzip estimate excludes JS and
HTTP headers.

## Repeat the measurements

Use the same machine, build profiles and feature flags. Run each binary
outside Cargo with no builds active. On macOS, prefix the executable with
`/usr/bin/time -lp` to collect process metrics. The chart fixture also
works with the published RXUI version. Comparing desktop versions requires
the corresponding menu and focus code on each side.

```sh
cargo test --locked --release -p verlet-ui --test chart_frames --no-run
cargo test --locked --release -p verlet-desktop --features mock --bin verlet-desktop --no-run
# Run the two executables Cargo prints with these arguments, respectively.
# chart_frames --ignored --nocapture
# live_desk_timings --ignored --nocapture
cargo build --release --locked --timings -p verlet-desktop --features mock
cargo build --release --locked --target wasm32-unknown-unknown -p verlet-web
```
