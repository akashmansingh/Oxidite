#!/usr/bin/env python3
"""Cross-platform headless visual screenshot verification runner for Oxidite (`oxidite-app`).

Runs `<bin> --dump-visual-snapshots <out-dir>` and verifies every expected 1280x800 PNG exists,
passes PNG magic/IHDR/IDAT structural checks, and contains real rasterized entropy rather than blank frames.
"""

from __future__ import annotations

import argparse
import struct
import sys
import zlib
from pathlib import Path
import subprocess

EXPECTED_SNAPSHOTS = [
    "01_empty_stage_onyx.png",
    "02_workspace_blocks_composer.png",
    "03_autocomplete_popup_multiline.png",
    "04_markdown_tables_and_image.png",
    "05_split_panes.png",
    "06_light_theme_solarized.png",
    "07_shell_profile_menu.png",
    "08_settings_appearance.png",
    "09_settings_shortcuts.png",
    "10_smart_tabs.png",
    "11_file_editor.png",
    "12_agent_find_github_issues.png",
    "13_new_session_profiles.png",
    "14_block_context_menu.png",
]
EXPECTED_W = 1280
EXPECTED_H = 800


def verify_png(path: Path) -> tuple[int, int, int]:
    raw = path.read_bytes()
    if raw[:8] != b"\x89PNG\r\n\x1a\n":
        raise AssertionError(f"{path}: invalid PNG signature")

    pos = 8
    width = 0
    height = 0
    idat_chunks: list[bytes] = []
    saw_iend = False

    while pos + 8 <= len(raw):
        length, chunk_type = struct.unpack(">I4s", raw[pos : pos + 8])
        pos += 8
        data = raw[pos : pos + length]
        pos += length + 4  # skip data + CRC
        if chunk_type == b"IHDR":
            width, height, bit_depth, color_type = struct.unpack(">IIBB", data[:10])
            if (width, height) != (EXPECTED_W, EXPECTED_H):
                raise AssertionError(
                    f"{path}: expected {EXPECTED_W}x{EXPECTED_H}, got {width}x{height}"
                )
            if bit_depth != 8 or color_type not in (2, 6):
                raise AssertionError(
                    f"{path}: unexpected bit_depth={bit_depth} color_type={color_type}"
                )
        elif chunk_type == b"IDAT":
            idat_chunks.append(data)
        elif chunk_type == b"IEND":
            saw_iend = True
            break

    if not saw_iend or not idat_chunks:
        raise AssertionError(f"{path}: missing IDAT or IEND chunk")

    decompressed = zlib.decompress(b"".join(idat_chunks))
    if len(decompressed) < height * 10:
        raise AssertionError(f"{path}: implausibly small decoded image stream")

    sample_stride = max(1, len(decompressed) // 4096)
    unique_bytes = len(set(decompressed[::sample_stride]))
    if unique_bytes < 4:
        raise AssertionError(f"{path}: image appears blank (unique_bytes={unique_bytes})")

    return width, height, len(raw)


def main() -> int:
    parser = argparse.ArgumentParser(description="Verify Oxidite desktop headless PNG snapshots")
    parser.add_argument("--bin", required=True, help="Path to oxidite executable")
    parser.add_argument("--out", required=True, help="Directory to write PNG snapshots")
    args = parser.parse_args()

    bin_path = Path(args.bin)
    out_dir = Path(args.out)
    out_dir.mkdir(parents=True, exist_ok=True)

    proc = subprocess.run(
        [str(bin_path), "--dump-visual-snapshots", str(out_dir)],
        capture_output=True,
        text=True,
        timeout=120,
    )
    if proc.returncode != 0:
        sys.stderr.write(f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}\n")
        return proc.returncode

    for name in EXPECTED_SNAPSHOTS:
        p = out_dir / name
        if not p.is_file():
            sys.stderr.write(f"missing snapshot: {p}\n")
            return 1
        w, h, nbytes = verify_png(p)
        print(f"verified {name}: {w}x{h} ({nbytes} bytes)")

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
