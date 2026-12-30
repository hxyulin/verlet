# RXUI upgrade measurements

Verlet compared crates.io RXUI 0.2.0 with 0.3.0-rc.1 on an Apple M5 Max with
128 GiB of memory. Version 0.3 keeps the view and updates only what changed.
It also has a CPU renderer. Verlet starts with `Rendering::Adaptive`, which
chooses the renderer by load. Set `VERLET_RENDERER=cpu` or
`VERLET_RENDERER=gpu` to force one.

Each number is the median of 7 processes, or 21 for the first picture. No
other build was running. The charts use a 1440 × 1000 target with four charts
of two traces, 10,000 samples each. The desktop uses 1280 × 820. All pictures
are drawn offscreen at scale 1.

## CPU work

Billions of instructions per process, including its setup. The simulated work
is the same for each version.

| Workload | 0.2 | 0.3 GPU | 0.3 CPU |
| --- | ---: | ---: | ---: |
| Replay | 19.69 | 11.83 | 38.75 |
| Zoom | 15.07 | 8.85 | 29.55 |
| Move crosshair | 12.10 | 1.47 | 8.19 |
| Rebuild the same view | 11.29 | 6.26 | 5.95 |
| Force a redraw | 8.27 | 1.18 | 0.87 |
| Live desktop | 6.87 | 1.09 | 1.06 |
| Paused desktop | 4.06 | 0.66 | 0.13 |
| Scroll the Browser | 5.46 | 0.84 | 0.38 |
| Search the Browser | 4.78 | 1.03 | 0.49 |
| First picture | 1.20 | 0.44 | 0.13 |

The CPU renderer needs about twice the instructions of 0.2 for replay and zoom.
Everywhere else it needs fewer. That is why Verlet does not force it.

## Frame time

Median milliseconds per frame. Charts stop at submit. Desktop frames on the GPU
include reading the picture back, and frames on the CPU leave out presenting it.
Compare the two renderers with care there.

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
| Replay | 3,291 | 1,404 | 1,394 |
| Zoom | 2,716 | 1,367 | 1,337 |
| Move crosshair | 2,647 | 191 | 125 |
| Rebuild the same view | 1,679 | 1,206 | 1,167 |
| Force a redraw | 181 | 40 | 1 |
| Live desktop | 5,575 | 333 | 263 |
| Paused desktop | 197 | 71 | 2 |
| Scroll the Browser | 4,789 | 215 | 134 |
| Search the Browser | 3,148 | 963 | 881 |
| First picture | 106,702 | 30,103 | 19,684 |

## Memory

Peak MiB per process.

| Measurement | 0.2 | 0.3 GPU | 0.3 CPU |
| --- | ---: | ---: | ---: |
| Live desktop, resident | 104 | 40 | 29 |
| Live desktop, physical footprint | 364 | 354 | 12 |
| Chart replay, resident | 113 | 52 | 43 |
| Chart replay, physical footprint | 385 | 379 | 32 |

Most of the footprint with the GPU belongs to Metal. It hardly changed.

Three runs of 18,000 live frames, or five simulated minutes, found no
meaningful growth. Resident memory with the GPU settled near 105 MiB on 0.2 and
41 MiB on 0.3. These runs shared the machine with other builds.

## Builds and downloads

| Measurement | 0.2 | 0.3 |
| --- | ---: | ---: |
| Desktop executable, bytes | 51,086,944 | 47,142,912 |
| WebAssembly after wasm-bindgen, bytes | 10,923,251 | 12,027,077 |
| WebAssembly gzip level 6, bytes | 3,558,553 | 3,796,509 |
| Rebuild verlet-ui and desktop | 14.29 s | 16.38 s |
| Rebuild verlet-ui and web | 4.21 s | 4.92 s |

The rebuild times are single runs with warm dependencies.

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
