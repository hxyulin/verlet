"""Capture paired offscreen pictures from release test binaries. Run under a GPU lock."""
import argparse
import os
from pathlib import Path
import re
import struct
import subprocess
import tempfile
import zlib

DESKTOP = """
native_reference_panels
native_guide_from_welcome_to_the_end
native_mock_board_reviews_and_executes_without_a_probe
native_status_bar_opens_the_live_session_without_a_probe_picker
native_can_inspector
native_rtt_console
native_session_map
native_the_bar_and_the_rows_show_what_a_capture_holds
native_controls_for_paged_signals
native_browser_walkthrough_finds_and_edits_a_gain_beside_a_watch
native_peripherals_show_metadata_and_the_controls_of_a_linked_signal
native_narrow_window_keeps_watch_actions_and_demos_reachable
native_drafts_go_through_one_checked_review
native_menus_reach_every_entry_and_a_requested_disconnect_is_no_lost_link
native_connect_keeps_risky_options_in_view
native_dialogs_share_the_edges_of_their_columns
native_replay_lists_the_writes_that_the_recording_holds
native_chart_toolbar_stays_whole_in_the_smallest_window
native_controls_for_the_model_view
native_controls_for_states
native_controls_for_triggers
native_controls_for_analysis
native_controls_for_shared_transforms
native_trace_color_editor_validates_previews_and_applies
native_plot_menu_names_scales_and_refusals
native_open_and_compare_recorded_trials_offline
""".split()
WEB = ["native_controls_drive_the_docked_shell_on_one_rendered_surface"]


def chunk(tag, data):
    return struct.pack(">I", len(data)) + tag + data + struct.pack(">I", zlib.crc32(tag + data))


def png(raw, width, height):
    assert len(raw) == width * height * 4
    pixels = raw
    stride = width * 4
    rows = b"".join(b"\0" + pixels[i:i + stride] for i in range(0, len(raw), stride))
    header = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header)
            + chunk(b"sRGB", b"\0") + chunk(b"IDAT", zlib.compress(rows, 3)) + chunk(b"IEND", b""))


def convert(root, out):
    out.mkdir(parents=True, exist_ok=True)
    index = ["# RXUI reference frames", "", "Scale 1. Mock sessions and local fixtures. "
             "Live reader timestamps, simulated motion and temporary paths may vary.", ""]
    for test in sorted(root.iterdir()):
        index.extend([f"## `{test.name}`", ""])
        for dark in sorted(test.glob("*-dark-[0-9]*.rgba")):
            name, w, h = re.fullmatch(r"(.+)-dark-(\d+)x(\d+)", dark.stem).groups()
            if name.endswith(("-contrast", "-light", "-dark")) and "guide_from" in test.name:
                if not name.endswith("-dark"):
                    continue
                name = name[:-5]
            links = []
            for look in ("light", "dark"):
                raw = dark.with_name(dark.name.replace(f"-dark-{w}x", f"-{look}-{w}x"))
                if "guide_from" in test.name:
                    raw = dark.with_name(f"{name}-{look}-{look}-{w}x{h}.rgba")
                file = f"{test.name.split('::')[-1]}-{name}-{look}-{w}x{h}.png"
                (out / file).write_bytes(png(raw.read_bytes(), int(w), int(h)))
                links.append(f"[{look}]({file})")
            index.append(f"- {name} {w} × {h} · " + " · ".join(links))
        index.append("")
    (out / "index.md").write_text("\n".join(index))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("web", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(dir=os.getenv("RAMTMP") or "/tmp") as tmp:
        for binary, cases in [(args.desktop, DESKTOP), (args.web, WEB)]:
            listed = subprocess.check_output([binary.resolve(), "--ignored", "--list"], text=True)
            names = [line.removesuffix(": test") for line in listed.splitlines() if line.endswith(": test")]
            selected = [name for name in names if name.split("::")[-1] in cases]
            if sorted(name.split("::")[-1] for name in selected) != sorted(cases):
                raise RuntimeError(f"Expected exactly one ignored test per picture fixture in {binary}")
            subprocess.run([binary.resolve(), "--ignored", "--test-threads=4", "--exact", *selected],
                           env=dict(os.environ, VERLET_PICTURES=tmp), check=True, timeout=180)
        convert(Path(tmp), args.output)
