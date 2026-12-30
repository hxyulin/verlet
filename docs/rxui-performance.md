# RXUI upgrade measurements

Verlet compared crates.io RXUI 0.2.0 with 0.3.0-rc.2 on an Apple M5 Max with
128 GiB of memory. Version 0.3 keeps the view and updates only what changed.
It also has a CPU renderer. Verlet starts with `Rendering::Adaptive`, which
chooses the renderer by load. Set `VERLET_RENDERER=cpu` or
`VERLET_RENDERER=gpu` to force one.

Each number is the median of 7 processes, or 21 for the first picture. Other
projects used the machine during the rc.2 run. That does not change the counted
work, but it slowed every version. So the frame times come from a quiet run with
0.3.0-rc.1.

The charts use a 1440 × 1000 target with four charts of two traces, 10,000
samples each. The desktop uses 1280 × 820. All pictures are drawn offscreen at
scale 1.

## CPU work

Billions of instructions per process, including its setup. The simulated work
is the same for each version.

| Workload | 0.2 | 0.3 GPU | 0.3 CPU |
| --- | ---: | ---: | ---: |
| Replay | 19.73 | 11.60 | 38.29 |
| Zoom | 15.08 | 8.61 | 29.16 |
| Move crosshair | 12.09 | 1.47 | 8.18 |
| Rebuild the same view | 11.29 | 5.99 | 5.67 |
| Force a redraw | 8.26 | 1.18 | 0.85 |
| Live desktop | 6.88 | 1.10 | 1.07 |
| Paused desktop | 4.09 | 0.68 | 0.13 |
| Scroll the Browser | 5.47 | 0.85 | 0.38 |
| Search the Browser | 4.89 | 1.06 | 0.49 |
| First picture | 1.19 | 0.43 | 0.13 |

The CPU renderer needs about twice the instructions of 0.2 for replay and zoom.
Everywhere else it needs fewer. That is why Verlet does not force it.

## Frame time

Median milliseconds per frame on 0.3.0-rc.1. Charts stop at submit. Desktop
frames on the GPU include reading the picture back, and frames on the CPU leave
out presenting it. Compare the two renderers with care there.

| Workload | 0.2 | 0.3 GPU | 0.3 CPU |
| --- | ---: | ---: | ---: |
| Replay | 1.950 | 1.087 | 2.147 |
| Zoom | 1.419 | 0.787 | 1.655 |
| Move crosshair | 1.161 | 0.055 | 0.833 |
| Rebuild the same view | 1.062 | 0.495 | 0.503 |
| Force a redraw | 0.665 | 0.015 | 0.000 |
| Live desktop | 1.269 | 0.292 | 0.085 |
| Paused desktop | 0.799 | 0.263 | 0.000 |
| Scroll the Browser | 1.022 | 0.246 | 0.030 |
| Search the Browser | 0.866 | 0.264 | 0.027 |
| First picture | 75.112 | 33.890 | 4.699 |

## Allocations per frame

| Workload | 0.2 | 0.3 GPU | 0.3 CPU |
| --- | ---: | ---: | ---: |
| Replay | 3,291 | 1,409 | 1,398 |
| Zoom | 2,716 | 1,372 | 1,342 |
| Move crosshair | 2,647 | 191 | 125 |
| Rebuild the same view | 1,679 | 1,211 | 1,172 |
| Force a redraw | 181 | 40 | 1 |
| Live desktop | 5,575 | 338 | 268 |
| Paused desktop | 197 | 75 | 6 |
| Scroll the Browser | 4,789 | 190 | 109 |
| Search the Browser | 3,148 | 966 | 884 |
| First picture | 106,702 | 29,615 | 19,212 |

## Memory

Peak MiB per process.

| Measurement | 0.2 | 0.3 GPU | 0.3 CPU |
| --- | ---: | ---: | ---: |
| Live desktop, resident | 105 | 40 | 29 |
| Live desktop, physical footprint | 365 | 355 | 13 |
| Chart replay, resident | 125 | 66 | 59 |
| Chart replay, physical footprint | 396 | 392 | 47 |

Most of the footprint with the GPU belongs to Metal. It hardly changed.

Three runs of 18,000 live frames, or five simulated minutes, found no
meaningful growth. Resident memory with the GPU settled near 105 MiB on 0.2 and
41 MiB on 0.3.0-rc.1. These runs shared the machine with other builds.

## Builds and downloads

| Measurement | 0.2 | 0.3 |
| --- | ---: | ---: |
| Desktop executable, bytes | 51,086,944 | 47,221,056 |
| WebAssembly after wasm-bindgen, bytes | 10,923,251 | 12,085,498 |
| WebAssembly gzip level 6, bytes | 3,558,553 | 3,807,920 |
| Rebuild verlet-ui and desktop | 14.29 s | 16.38 s |
| Rebuild verlet-ui and web | 4.21 s | 4.92 s |

The rebuild times are single runs with warm dependencies on 0.3.0-rc.1.

## Not measured

The screen was locked, so no real window was measured. That leaves out
presentation, input delay, idle power and the switch between renderers. Retina
scale, Windows, Linux and frame times in a browser are not measured either.

## Repeat the measurements

Put the two test executables of each version in `<root>/<version>/` as `chart`
and `desk`. Run them with no builds active.

```sh
cargo test --release --locked -p verlet-ui -p verlet-desktop --features mock --lib --test chart_frames --no-run
VERLET_RENDERER=gpu python3 tools/rxui_bench.py --root <root> --repeats 7 --output <root>/gpu 0.2 0.3
VERLET_RENDERER=cpu python3 tools/rxui_bench.py --root <root> --repeats 7 --output <root>/cpu 0.3
VERLET_RENDERER=gpu python3 tools/rxui_bench.py --root <root> --leak --output <root>/leak 0.2 0.3
```
