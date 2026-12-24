#!/usr/bin/env python3
"""Font subsetting tool skeleton for fanqie-mp4 (NOT yet implemented).

Goal: turn a full CJK font into the compact bitmap font the firmware ships
(see docs/font-subset.md for the design and size budget).

Planned pipeline:
  1. Collect the character set:
       - a base set (e.g. GB2312 level-1+2, 6763 chars), and/or
       - every character appearing in a directory of book TXT files,
     so the subset covers what the user actually reads.
  2. Rasterize each glyph at the target pixel size (default 20px, 4bpp
     grayscale) from the source font (Noto Sans/Serif CJK SC).
  3. Pack glyphs into a binary blob with a compact index:
       header (magic, version, px size, bpp, glyph count)
       index  (sorted codepoints -> offset, for binary search on device)
       bitmaps (row-major, 4bpp packed two pixels per byte)
     plus a JSON manifest (charset, sizes, source font + license) for
     reproducibility.
  4. Optionally also emit a subsetted TTF via fontTools for comparison.

Inputs (planned):
  --font PATH        source TTF/TTC (TTC face via --font-index)
  --charset NAME     base charset: gb2312 | common3500 | none
  --books DIR        scan *.txt under DIR, add all used characters
  --px N             glyph pixel size (default 20)
  --bpp N            bits per pixel: 1 | 2 | 4 (default 4)
  --out PATH         output .bin blob (manifest written next to it)

Output (planned): <out>.bin + <out>.json manifest.

Status: skeleton only. Argument parsing and the dry-run plan below work;
rasterization/packing are TODO. Dependencies when implemented:
fontTools + Pillow (pip), or a small Rust helper using ab_glyph to match
the simulator's rasterizer.
"""

import argparse
import sys


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--font", required=True, help="source TTF/TTC font path")
    p.add_argument("--font-index", type=int, default=0, help="TTC face index")
    p.add_argument(
        "--charset",
        choices=["gb2312", "common3500", "none"],
        default="gb2312",
        help="base character set",
    )
    p.add_argument("--books", help="directory of book .txt files to scan for used chars")
    p.add_argument("--px", type=int, default=20, help="glyph pixel size")
    p.add_argument("--bpp", type=int, choices=[1, 2, 4], default=4, help="bits per pixel")
    p.add_argument("--out", required=True, help="output .bin path")
    p.add_argument("--dry-run", action="store_true", help="print the plan and exit")
    return p.parse_args()


def estimate_bytes(char_count: int, px: int, bpp: int) -> int:
    """Rough blob size: bitmaps + 8 bytes/glyph index (codepoint + offset)."""
    bitmap = char_count * px * px * bpp // 8
    index = char_count * 8
    return bitmap + index


def main() -> int:
    args = parse_args()

    # TODO(step 1): build charset from --charset base set + --books scan.
    # TODO(step 2): rasterize glyphs (fontTools + Pillow, or ab_glyph helper).
    # TODO(step 3): pack blob + write JSON manifest.
    # TODO(step 4): verify round-trip: re-read blob, render a sample page
    #               in the simulator, compare against the source font.

    plan = [
        f"font        : {args.font} (index {args.font_index})",
        f"base charset: {args.charset}",
        f"books dir   : {args.books or '(none)'}",
        f"glyph       : {args.px}px, {args.bpp}bpp",
        f"output      : {args.out} (+ .json manifest)",
        "size estimate (6763 chars): "
        f"~{estimate_bytes(6763, args.px, args.bpp) / 1024:.0f} KiB",
    ]
    print("\n".join(plan))

    if args.dry_run:
        print("\ndry-run: skeleton only, nothing written.")
        return 0

    print(
        "\nerror: font subsetting is not implemented yet (skeleton). "
        "See docs/font-subset.md.",
        file=sys.stderr,
    )
    return 2


if __name__ == "__main__":
    raise SystemExit(main())
