"""macOS RXUI measurements. Build and copy the test executables first.

cargo test --release --locked -p verlet-ui -p verlet-desktop --features mock --lib --test chart_frames --no-run
Copy chart_frames-* to ROOT/LABEL/chart and verlet_desktop-* to ROOT/LABEL/desk.
Under an isolated Metal reservation run
python3 tools/rxui_bench.py --root ROOT 0.2 0.3
Add --leak to run only the accelerated five-minute checks.
"""
import argparse
import ctypes
import json
import os
from pathlib import Path
import re
import statistics
import subprocess

CHART = ("replay", "zoom", "hover", "idle", "rebuild")
DESK = ("startup", "live", "paused", "scroll", "search")
METRICS = ("instructions", "p50_ms", "p95_ms", "allocations", "user_s", "sys_s",
           "peak_rss_bytes", "peak_footprint_bytes")


def memory(pid, seconds):
    # Darwin rusage_info_v2 starts with a 16-byte UUID and 18 uint64_t fields.
    usage = (ctypes.c_uint64 * 20)()
    if ctypes.CDLL(None, use_errno=True).proc_pid_rusage(pid, 2, ctypes.byref(usage)):
        raise OSError(ctypes.get_errno(), "proc_pid_rusage")
    return dict(seconds=seconds, rss_bytes=usage[8], footprint_bytes=usage[9])


def parse(output, case):
    def number(pattern, cast=int):
        match = re.search(pattern, output, re.M)
        if not match:
            raise ValueError(f"Missing {pattern!r} in {output}")
        return cast(match[1])

    if case in CHART:
        row = re.search(rf"^{case}\s+([\d.]+)\s+([\d.]+)\s+\|", output, re.M)
        if not row:
            raise ValueError(output)
        times = [*map(float, row.groups()), number(r"allocs ([\d.]+)", float)]
    else:
        row = re.search(r"METRIC ([\d.]+) ([\d.]+) ([\d.]+)", output)
        if not row:
            raise ValueError(output)
        times = list(map(float, row.groups()))
    return dict(p50_ms=times[0], p95_ms=times[1], allocations=times[2],
                instructions=number(r"(\d+)\s+instructions retired"),
                user_s=number(r"^user ([\d.]+)", float),
                sys_s=number(r"^sys ([\d.]+)", float),
                peak_rss_bytes=number(r"(\d+)\s+maximum resident set size"),
                peak_footprint_bytes=number(r"(\d+)\s+peak memory footprint"))


def run(root, label, case, repeat):
    chart = case in CHART
    binary = root / label / ("chart" if chart else "desk")
    name = "chart_frames" if chart else "tests::performance::desktop_frames"
    command = ["/usr/bin/time", "-lp", binary.resolve(), "--ignored", "--nocapture",
               "--test-threads=4", "--exact", name]
    env = dict(os.environ, LC_ALL="C", VERLET_WORKLOAD=case, VERLET_SAMPLE_MEMORY="1")
    lines, samples = [], []
    with subprocess.Popen(command, env=env, text=True, stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as proc:
        for line in proc.stdout:
            lines.append(line)
            if match := re.search(r"MEMORY (\d+) (\d+)", line):
                samples.append(memory(*map(int, match.groups())))
                print("", file=proc.stdin, flush=True)
        output = "".join(lines)
        if proc.wait() or "1 passed" not in output:
            raise RuntimeError(output)
    result = dict(label=label, case=case, repeat=repeat, **parse(output, case))
    if case == "leak":
        if [s["seconds"] for s in samples] != list(range(0, 301, 60)):
            raise ValueError(samples)
        result["retained"] = samples
    return result


def save(path, runs):
    lines = ["# RXUI offscreen results", "",
             "Provisional on a shared build host. Medians of independent processes. "
             "CPU counters and peaks include setup and warmup. Frame timers exclude warmup. "
             "Charts stop at submit. Desktop includes readback.", "",
             "| Version | Workload | Runs | Instructions (G) | p50 ms | p95 ms | Alloc/frame | User s | System s | Peak RSS MiB | Peak footprint MiB |",
             "|" + "---|" * 11]
    summaries = []
    for case, label in dict.fromkeys((r["case"], r["label"]) for r in runs):
        rows = [r for r in runs if (r["case"], r["label"]) == (case, label)]
        stats = {k: statistics.median(r[k] for r in rows) for k in METRICS}
        if case == "startup":
            stats["p95_ms"] = sorted(r["p50_ms"] for r in rows)[(len(rows) - 1) * 95 // 100]
        summaries.append(dict(case=case, label=label, runs=len(rows), **stats))
        values = [stats[k] for k in METRICS]
        values[0] /= 1e9
        values[-2:] = [v / 2**20 for v in values[-2:]]
        lines.append(f"| {label} | {case} | {len(rows)} | " +
                     " | ".join(f"{v:.3f}" for v in values) + " |")
    for r in runs:
        if "retained" in r:
            lines.extend(["", f"## {r['label']} run {r['repeat']}", "",
                          "| Simulated s | Current RSS MiB | Current footprint MiB |",
                          "|---|---|---|"])
            for m in r["retained"]:
                lines.append(f"| {m['seconds']} | {m['rss_bytes']/2**20:.2f} | {m['footprint_bytes']/2**20:.2f} |")
    path.with_suffix(".json").write_text(json.dumps(dict(provisional=True, runs=runs, summary=summaries), indent=2) + "\n")
    path.with_suffix(".md").write_text("\n".join(lines) + "\n")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, required=True)
    parser.add_argument("--output", type=Path)
    parser.add_argument("--repeats", type=int, default=3)
    parser.add_argument("--leak", action="store_true")
    parser.add_argument("labels", nargs="+")
    args = parser.parse_args()
    if args.repeats < 3 or len(args.labels) > 2 or len(set(args.labels)) != len(args.labels):
        parser.error("Use one or two distinct labels and at least three repeats")
    dest = args.output or args.root / ("leak" if args.leak else "results")
    runs = []
    for case in (("leak",) if args.leak else CHART + DESK):
        repeats = max(21, args.repeats) if case == "startup" else args.repeats
        for i in range(repeats):
            for label in args.labels:
                print(label, case, i + 1, flush=True)
                runs.append(run(args.root, label, case, i + 1))
                save(dest, runs)
