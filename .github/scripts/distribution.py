"""Render the WinGet preview submission and the private tap from a signed release."""

import argparse
from pathlib import Path
import re
import subprocess

ROOT = Path(__file__).resolve().parents[2]
TEMPLATES = ROOT / ".github/packaging"
IDENTIFIER = "hxyulin.Verlet.Preview"
SCHEMA = "1.28.0"


def verified_digests(dist, key):
    manifest = dist / "SHA256SUMS"
    subprocess.run([
        "openssl", "pkeyutl", "-verify", "-rawin", "-pubin", "-inkey", key,
        "-in", manifest, "-sigfile", dist / "SHA256SUMS.sig",
    ], check=True)
    digests = {}
    for line in manifest.read_text(encoding="ascii").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64})  ([a-zA-Z0-9._-]+)", line)
        if not match or match[2] in digests:
            raise ValueError(f"Invalid or duplicate checksum entry: {line!r}")
        digests[match[2]] = match[1]
    return digests


def render(tag, digests):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+-alpha(?:\.[0-9]+)?", tag):
        raise ValueError("Expected an alpha tag for the preview channel")
    version = tag[1:]
    fields = dict(
        version=version, schema=SCHEMA, identifier=IDENTIFIER,
        windows=digests[f"verlet-{version}-x86_64-pc-windows-msvc.zip"].upper(),
        mac_arm=digests[f"verlet-{version}-aarch64-apple-darwin.zip"],
        mac_intel=digests[f"verlet-{version}-x86_64-apple-darwin.zip"],
        linux=digests[f"verlet-{version}-x86_64-unknown-linux-gnu.zip"],
        dmg_arm=digests[f"Verlet-{version}-macOS-aarch64.dmg"],
        dmg_intel=digests[f"Verlet-{version}-macOS-x86_64.dmg"],
    )
    winget = Path("winget-pkgs/manifests", IDENTIFIER[0].lower(), *IDENTIFIER.split("."), version)
    files = {
        winget / f"{IDENTIFIER}.yaml": "manifest.version.yaml",
        winget / f"{IDENTIFIER}.installer.yaml": "manifest.installer.yaml",
        winget / f"{IDENTIFIER}.locale.en-US.yaml": "manifest.defaultLocale.yaml",
        Path("homebrew-tap/Formula/verlet.rb"): "verlet.rb",
        Path("homebrew-tap/Casks/verlet-desktop.rb"): "verlet-desktop.rb",
    }
    return {
        dest: (TEMPLATES / f"{src}.in").read_text(encoding="utf-8").format(**fields)
        for dest, src in files.items()
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tag")
    parser.add_argument("--dist", type=Path, default=ROOT / "target/dist")
    parser.add_argument("--output", type=Path, default=ROOT / "target/distribution")
    parser.add_argument("--rehearsal-key", type=Path, help="Disposable public key for CI previews")
    args = parser.parse_args()
    key = args.rehearsal_key or ROOT / "release-key.pem"
    files = render(args.tag, verified_digests(args.dist, key))
    dest = args.output / ("preview" if args.rehearsal_key else "release") / args.tag
    for relative, content in files.items():
        path = dest / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content, encoding="utf-8", newline="\n")
    print(f"Wrote {len(files)} package files to {dest}")


if __name__ == "__main__":
    main()
