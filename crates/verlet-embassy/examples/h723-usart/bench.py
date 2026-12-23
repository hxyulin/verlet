"""Check a flashed DM-MC02 against a Damiao receiver on an isolated CAN1 bus."""

import argparse
import json
from pathlib import Path
import subprocess


def cli(*args):
    result = subprocess.run(["verlet", *args], stdout=subprocess.PIPE, text=True)
    if result.returncode:
        raise SystemExit(result.stdout.strip() or f"Verlet exited with status {result.returncode}")
    return result.stdout.strip()


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def expected(run, sweep):
    number = run.to_bytes(4, "little")
    yield False, b"VLT1" + number
    if sweep:
        for index in range(18):
            data = bytes([number[0] ^ index]) + number[1:] + b"VLT1"
            yield index >= 9, data[:index % 9]


def check_capture(events, summary, run, sweep):
    frames = list(expected(run, sweep))
    require(summary["kind"] == "summary" and summary["rx"] == len(frames)
            and all(summary[k] == 0 for k in ("tx_echoes", "bus_errors", "reader_drops",
                                              "backend_drops", "send_completions")),
            f"Unexpected capture totals: {summary}")
    require(len(events) == len(frames), f"Unexpected bus events: {events}")
    for i, (event, (extended, data)) in enumerate(zip(events, frames)):
        require(event["kind"] == "rx" and event["format"] == "classic"
                and not event["remote"] and event["id"] == 0x5A1
                and event["extended"] == extended and event["dlc"] == len(data)
                and event["data"] == list(data), f"Frame {i} differs: {event}")


def exercise(args, sid):
    def session(*cmd):
        return json.loads(cli(*cmd, "--session", sid, "--json"))

    def snapshot():
        names = "ticks run_id sweep active completed failed rejected tx".split()
        rows = session("read", *("bench." + key for key in names))
        return {row["capability"][6:]: row["value"] for row in rows}

    def write(name, value, previous):
        session("write", "bench." + name, str(value), "--expect", str(previous))

    require(session("board", "verify", "--elf", args.elf)["status"] == "verified",
            "Firmware mismatch")
    before = snapshot()
    require(not before["active"] and before["sweep"] == 0, f"Expected idle defaults: {before}")
    run = int(before["run_id"]) + 1
    require(run <= 0xFFFFFF, "No run IDs left in this boot")
    # The CLI flushes its bus header after checking timing and enabling the receiver.
    cmd = ["verlet", "can", "dump", args.adapter, "--read-only", "--bitrate", "1000000",
           "--duration-ms", "3000", "--jsonl", "--output", args.output]
    with subprocess.Popen(cmd, text=True, stdout=subprocess.PIPE) as capture:
        header = capture.stdout.readline()
        require(header and json.loads(header)["kind"] == "bus" and capture.poll() is None,
                "Receiver failed to start")
        if args.sweep:
            write("sweep", 1, 0)
        try:
            write("run_id", run, before["run_id"])
        finally:
            if args.sweep:
                write("sweep", 0, 1)
        rows = [json.loads(line) for line in capture.stdout]
        require(capture.wait() == 0 and rows, "Capture did not finish")
    after = snapshot()
    print(json.dumps({"before": before, "after": after, "summary": rows[-1]}), flush=True)
    if after["failed"] == run:
        # Read only after failure. Reading PSR clears the last error code.
        status = session("inspect", "register", "FDCAN1.PSR")
        fields = {f["name"]: f["value"] for f in status["fields"]}
        raise SystemExit(f"Run {run} failed. FDCAN1 LEC={fields['LEC']}, bus-off={fields['BO']}")
    require(not after["active"] and after["completed"] == run and after["run_id"] == run
            and after["tx"] - before["tx"] == (19 if args.sweep else 1)
            and after["ticks"] != before["ticks"]
            and all(after[k] == before[k] for k in ("failed", "rejected", "sweep")),
            "Board did not confirm the expected sends")
    check_capture(rows[:-1], rows[-1], run, args.sweep)
    replay = [json.loads(line) for line in cli("can", "replay", args.output, "--jsonl").splitlines()]
    require(replay[0]["kind"] == "bus" and replay[0]["failure"] is None
            and replay[1:] == rows[:-1], "MCAP replay differs from the live capture")
    print(f"Run {run} passed. Board TX, adapter RX and replay all matched ({len(rows) - 1}).")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--probe", required=True)
    parser.add_argument("--adapter", required=True)
    parser.add_argument("--elf", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--sweep", action="store_true", help="append 18 Classic CAN frames")
    args = parser.parse_args()
    require(not args.output.exists(), "Choose a new MCAP path")
    sid = cli("--chip", "STM32H723VG", "--probe", args.probe, "--elf", args.elf, "attach")
    try:
        exercise(args, sid)
    finally:
        cli("detach", sid)


if __name__ == "__main__":
    main()
