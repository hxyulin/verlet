"""Package a native Verlet build and smoke-test the extracted executables."""

from concurrent.futures import ThreadPoolExecutor
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import subprocess
import tempfile
import time
import tomllib
import uuid
import zipfile


def output(*args):
    return subprocess.check_output(args, text=True, timeout=30).strip()


def check_offline(cli, version):
    env = dict(os.environ, VERLET_DAEMON_ENDPOINT=f"package-{uuid.uuid4().hex}")

    def run(*args):
        return subprocess.check_output(
            [cli, *args], cwd=cli.parent, env=env, text=True, timeout=30,
        )

    report = json.loads(run("doctor", "--json"))
    if (report["version"] != version or report["daemon_running"]
            or not report["demo"] or not report["embedded_viewer"]):
        raise ValueError("The extracted CLI failed the offline installation check")
    for name in ("START-HERE.txt", "skills/verlet/SKILL.md"):
        if not (cli.parent / name).read_text(encoding="utf-8").strip():
            raise ValueError(f"Missing {name} in the archive")
    run("--mock", "record", "sim.speed", "--count", "4", "--rate", "100", "-o", "test.mcap")
    for name in ("test.mcap", "pi-gain-step.mcap"):
        rows = run("replay", name, "--instant", "--count", "4", "--jsonl")
        if not any(json.loads(row)["kind"] == "sample" for row in rows.splitlines()):
            raise ValueError(f"Missing replay sample from {name}")


def check_viewer(cli):
    # The extracted CLI must serve its own bundle without a checkout or a board.
    env = dict(os.environ, VERLET_DAEMON_ENDPOINT=f"package-{uuid.uuid4().hex}")
    with ThreadPoolExecutor(max_workers=1) as reader, subprocess.Popen(
        [cli, "--mock", "serve", "--port", "0", "--json"],
        stdout=subprocess.PIPE, cwd=cli.parent, env=env, text=True,
    ) as server:
        try:
            line = reader.submit(server.stdout.readline).result(timeout=30)
            if not line:
                raise RuntimeError("The extracted CLI did not start its viewer")
            port = json.loads(line)["port"]
            for path, mime, prefix in [
                ("/", "text/html", b"<"),
                ("/live.js", "javascript", b""),
                ("/replay", "text/html", b"<"),
                ("/verlet_web_bg.wasm", "application/wasm", b"\0asm"),
            ]:
                conn = HTTPConnection("127.0.0.1", port, timeout=10)
                try:
                    conn.request("GET", path)
                    response = conn.getresponse()
                    body = response.read()
                    if (response.status != 200 or mime not in response.getheader("Content-Type", "")
                            or not body or not body.lstrip().startswith(prefix)):
                        raise ValueError(f"Invalid embedded viewer response for {path}")
                finally:
                    conn.close()
        finally:
            server.kill()
    if os.name == "nt":
        # The auto-started daemon uses this binary until its idle timeout.
        deadline = time.monotonic() + 25
        while True:
            try:
                cli.unlink()
                break
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.2)


def main():
    workspace = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]
    version = workspace["version"]
    host = next(line.removeprefix("host: ") for line in output("rustc", "-vV").splitlines()
                if line.startswith("host: "))
    suffix = ".exe" if os.name == "nt" else ""
    binaries = {}
    archive = Path("target/dist") / f"verlet-{version}-{host}.zip"
    archive.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
        for package in ("verlet-cli", "verlet-daemon", "verlet-desktop"):
            manifest = Path("crates", package, "Cargo.toml")
            crate = tomllib.loads(manifest.read_text())
            binary = crate["bin"][0]["name"]
            metadata = crate["package"]["metadata"]["binstall"]
            url = metadata["pkg-url"].replace(" ", "").format(
                repo=workspace["repository"], version=version, target=host
            )
            entry = metadata["bin-dir"].replace(" ", "").format(
                **{"bin": binary, "binary-ext": suffix}
            )
            expected = f"{workspace['repository']}/releases/download/v{version}/{archive.name}"
            if url != expected or metadata["pkg-fmt"] != "zip" or entry != binary + suffix:
                raise ValueError(f"Check binstall metadata in {manifest}")
            binaries[package] = entry
            bundle.write(Path("target/release", entry), entry)
        bundle.write("skills/verlet/SKILL.md")
        for name in ("LICENSE-APACHE", "LICENSE-MIT", "docs/examples/tracking.verlet.toml",
                     "docs/examples/pi-gain-step.mcap", "docs/examples/START-HERE.txt"):
            bundle.write(name, Path(name).name)

    with tempfile.TemporaryDirectory() as tmp, zipfile.ZipFile(archive) as bundle:
        bundle.extractall(tmp)
        for package, name in binaries.items():
            path = Path(tmp, name)
            if os.name != "nt":
                mode = bundle.getinfo(name).external_attr >> 16
                path.chmod(mode & 0o777)
            actual = output(path, "--version")
            if actual != f"{package} {version}":
                raise ValueError(f"Unexpected version from {name}: {actual}")
        result = output(Path(tmp, binaries["verlet-cli"]), "--mock", "watch",
                        "motor.state", "--select", "speed", "--count", "1", "--jsonl")
        if not any(json.loads(row)["kind"] == "sample" for row in result.splitlines()):
            raise ValueError("Missing demo sample")
        check_offline(Path(tmp, binaries["verlet-cli"]), version)
        check_viewer(Path(tmp, binaries["verlet-cli"]))
    print(f"Verified {archive}")


if __name__ == "__main__":
    main()
