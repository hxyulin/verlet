"""Package a native Verlet build and smoke-test the extracted executables."""

import json
import os
from pathlib import Path
import subprocess
import tempfile
import tomllib
import zipfile


def output(*args):
    return subprocess.check_output(args, text=True, timeout=30).strip()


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
        for name in ("LICENSE-APACHE", "LICENSE-MIT", "docs/examples/tracking.verlet.toml"):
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
    print(f"Verified {archive}")


if __name__ == "__main__":
    main()
