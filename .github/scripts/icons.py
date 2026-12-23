# /// script
# dependencies = ["resvg-py==0.5.0", "pillow==13.0.0"]
# ///
"""Regenerate desktop assets from the site icon with uv run .github/scripts/icons.py."""

from io import BytesIO
from pathlib import Path

from PIL import Image
from resvg_py import svg_to_bytes


def icon(size):
    png = svg_to_bytes(svg_path="docs/assets/verlet.svg", width=size, height=size)
    return Image.open(BytesIO(png)).convert("RGBA")


assets = Path("crates/verlet-desktop/icons")
assets.mkdir(exist_ok=True)
(assets / "verlet.rgba").write_bytes(icon(64).tobytes())
icon(256).save(assets / "verlet.ico")
icon(512).save(assets / "verlet.png")
# Leave the same outer margin as other icons in the Dock.
mac = Image.new("RGBA", (1024, 1024))
mac.paste(icon(824), (100, 100))
mac.save(assets / "verlet.icns")
