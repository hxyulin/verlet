"""Build and check desktop downloads from the native release executable."""

import hashlib
import json
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tempfile
import tomllib
from urllib.request import urlopen

ICONS = Path("crates/verlet-desktop/icons")
DIST = Path("target/dist").resolve()
BINARY = Path("target/release/verlet-desktop")
RUNTIME = "https://github.com/AppImage/type2-runtime/releases/download/20251108/runtime-x86_64"
RUNTIME_SHA256 = "2fca8b443c92510f1483a883f60061ad09b46b978b2631c807cd873a47ec260d"


def run(*args):
    subprocess.run(args, check=True, timeout=180)


def check(binary, version, *args):
    actual = subprocess.check_output([binary, *args, "--version"], text=True, timeout=30)
    if actual.strip() != f"verlet-desktop {version}":
        raise ValueError(f"Unexpected version from {binary}: {actual}")
    print(f"Verified {binary}")


def licenses(directory):
    directory.mkdir(parents=True, exist_ok=True)
    for name in ("LICENSE-APACHE", "LICENSE-MIT"):
        shutil.copyfile(name, directory / name)


def macos(tmp, version, arch):
    app = tmp / "Verlet.app"
    contents = app / "Contents"
    resources = contents / "Resources"
    licenses(resources)
    shutil.copyfile(ICONS / "verlet.icns", resources / "verlet.icns")
    (contents / "MacOS").mkdir()
    shutil.copy(BINARY, contents / "MacOS/Verlet")
    helper = contents / "Helpers/verlet"
    helper.parent.mkdir()
    shutil.copy(BINARY.with_name("verlet"), helper)
    run("codesign", "--force", "--sign", "-", helper)
    numeric = version.split("-")[0]
    (contents / "Info.plist").write_bytes(plistlib.dumps({
        "CFBundleIdentifier": "io.github.hxyulin.verlet",
        "CFBundleName": "Verlet",
        "CFBundleExecutable": "Verlet",
        "CFBundleIconFile": "verlet.icns",
        "CFBundlePackageType": "APPL",
        "CFBundleShortVersionString": numeric,
        "CFBundleVersion": numeric,
        "LSApplicationCategoryType": "public.app-category.developer-tools",
        "NSHighResolutionCapable": True,
    }))
    archive = DIST / f"Verlet-{version}-macOS-{arch}.app.zip"
    run("codesign", "--force", "--sign", "-", app)
    run("ditto", "-c", "-k", "--keepParent", app, archive)
    run("ditto", "-x", "-k", archive, tmp / "unpacked")
    extracted = tmp / "unpacked/Verlet.app"
    run("codesign", "--verify", "--strict", extracted)
    check(extracted / "Contents/MacOS/Verlet", version)
    helper = extracted / "Contents/Helpers/verlet"
    run("codesign", "--verify", "--strict", helper)
    command = tmp / "Test bin/verlet"
    command.parent.mkdir()
    command.symlink_to(helper)
    if subprocess.check_output([command, "--version"], text=True, timeout=30).strip() != f"verlet-cli {version}":
        raise ValueError("Wrong CLI in the macOS bundle")
    rows = subprocess.check_output(
        [command, "--mock", "watch", "motor.state", "--select", "speed", "--count", "1", "--jsonl"],
        text=True, timeout=30,
    )
    if not any(json.loads(row)["kind"] == "sample" for row in rows.splitlines()):
        raise ValueError("Missing demo sample from the linked CLI")
    image = DIST / f"Verlet-{version}-macOS-{arch}.dmg"
    source = tmp / "image"
    source.mkdir()
    run("ditto", app, source / "Verlet.app")
    (source / "Applications").symlink_to("/Applications")
    run("hdiutil", "create", "-ov", "-volname", "Verlet", "-format", "UDZO",
        "-fs", "HFS+", "-srcfolder", source, image)
    run("hdiutil", "verify", image)
    mount = tmp / "mounted"
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-mountpoint", mount, image)
    try:
        if (mount / "Applications").readlink() != Path("/Applications"):
            raise ValueError("Missing Applications shortcut in disk image")
        bundled = mount / "Verlet.app"
        run("codesign", "--verify", "--strict", bundled)
        run("codesign", "--verify", "--strict", bundled / "Contents/Helpers/verlet")
        check(bundled / "Contents/MacOS/Verlet", version)
    finally:
        run("hdiutil", "detach", mount)


def windows(version):
    exe = DIST / f"Verlet-{version}-Windows-x86_64.exe"
    shutil.copyfile(BINARY.with_suffix(".exe"), exe)
    check(exe, version)
    digest = subprocess.check_output([exe, "--bundled-cli-sha256"], text=True, timeout=30)
    if digest.strip() != hashlib.sha256(BINARY.with_name("verlet.exe").read_bytes()).hexdigest():
        raise ValueError("The Windows app must embed the release CLI")


def linux(tmp, version):
    # dpkg rejects world-writable control directories, even inside a private tmpdir.
    os.umask(0o022)
    root = tmp / "debian/verlet-desktop"
    binary = root / "usr/bin/verlet-desktop"
    launcher = root / "usr/share/applications/verlet-desktop.desktop"
    icon = root / "usr/share/icons/hicolor/512x512/apps/verlet-desktop.png"
    for path in (binary, launcher, icon):
        path.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy(BINARY, binary)
    shutil.copyfile(ICONS / "verlet.png", icon)
    licenses(root / "usr/share/doc/verlet-desktop")
    launcher.write_text("""[Desktop Entry]
Type=Application
Name=Verlet
Exec=verlet-desktop %f
Icon=verlet-desktop
Terminal=false
Categories=Development;Debugger;
StartupWMClass=verlet-desktop
""")
    run("desktop-file-validate", launcher)
    debian(tmp, root, binary, version)

    for name, path in [("AppRun", binary), (launcher.name, launcher),
                       (icon.name, icon), (".DirIcon", icon)]:
        (root / name).symlink_to(path.relative_to(root))
    with urlopen(RUNTIME, timeout=60) as response:
        runtime = response.read()
    if hashlib.sha256(runtime).hexdigest() != RUNTIME_SHA256:
        raise ValueError("AppImage runtime checksum mismatch")
    squashfs = tmp / "payload.squashfs"
    run("mksquashfs", root, squashfs, "-all-root", "-noappend", "-no-progress", "-quiet")
    image = DIST / f"Verlet-{version}-Linux-x86_64.AppImage"
    with image.open("wb") as out, squashfs.open("rb") as payload:
        out.write(runtime)
        shutil.copyfileobj(payload, out)
    image.chmod(0o755)
    # Hosted runners do not need FUSE to exercise the actual AppImage runtime.
    check(image, version, "--appimage-extract-and-run")


def debian(tmp, root, binary, version):
    # Derive minimum linked library versions from the actual ELF. Window and
    # graphics libraries loaded at runtime do not appear in its NEEDED entries.
    (tmp / "debian/control").write_text("Source: verlet-desktop\n")
    control = root / "DEBIAN"
    control.mkdir()
    deps = subprocess.check_output(["dpkg-shlibdeps", "-O", binary.relative_to(tmp)],
                                   cwd=tmp, text=True)
    linked = deps.strip().removeprefix("shlibs:Depends=")
    control.joinpath("control").write_text(f"""Package: verlet-desktop
Version: {version.replace('-', '~', 1)}
Architecture: amd64
Section: devel
Priority: optional
Maintainer: hxyulin <hxyulin@users.noreply.github.com>
Depends: {linked}, libxkbcommon0, libwayland-client0 | libx11-6, libvulkan1 | libegl1
Description: Live signal plots and debugging for embedded targets
""")
    deb = DIST / f"verlet-desktop_{version}_amd64.deb"
    run("dpkg-deb", "--root-owner-group", "--build", root, deb)
    shutil.rmtree(control)
    run("dpkg-deb", "--extract", deb, tmp / "unpacked")
    check(tmp / "unpacked/usr/bin/verlet-desktop", version)


def main():
    version = tomllib.loads(Path("Cargo.toml").read_text())["workspace"]["package"]["version"]
    host = subprocess.check_output(["rustc", "-vV"], text=True).split("host: ")[1].splitlines()[0]
    DIST.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as directory:
        tmp = Path(directory)
        if host == "x86_64-unknown-linux-gnu":
            linux(tmp, version)
        elif host == "x86_64-pc-windows-msvc":
            windows(version)
        elif host in ("aarch64-apple-darwin", "x86_64-apple-darwin"):
            macos(tmp, version, host.split("-")[0])
        else:
            raise ValueError(f"Unsupported release host {host}")


if __name__ == "__main__":
    main()
