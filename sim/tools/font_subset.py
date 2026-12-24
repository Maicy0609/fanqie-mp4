#!/usr/bin/env python3
"""Rasterize a CJK source font into fanqie-mp4 bitmap-font blobs.

Source font: Noto Sans CJK SC (SIL Open Font License 1.1). The subset
blobs are derived works of that font and must ship with the OFL text
(assets/font/LICENSE-OFL.txt); the JSON manifest next to every blob
records the source file, its SHA-256 and the licence for
reproducibility. CC-NC licensed fonts/code must never be used here.

Blob format ``FQF1`` version 1 (all integers little-endian):

  header (32 bytes)
    0  magic "FQF1"          4s
    4  version               u16 (=1)
    6  header_len            u16 (=32)
    8  px                    u8   cell edge (square cell, px x px)
    9  bpp                   u8   1 | 2 | 4
    10 reserved              u16  (=0)
    12 glyph_count           u32
    16 index_offset          u32  (=32)
    20 bitmap_offset         u32  (=32 + glyph_count*12)
    24 glyph_bytes           u32  bytes per glyph bitmap
    28 crc32                 u32  CRC-32 of index+bitmaps
  index (glyph_count * 12 bytes, sorted by codepoint -> binary search)
    codepoint u32, bitmap_offset u32 (relative to bitmap area start),
    advance u8 (pixels), flags u8 (=0), reserved u16 (=0)
  bitmaps
    glyph_count fixed-size cells, row-major top-to-bottom; each row is
    px pixels packed MSB-first at bpp bits/pixel (4bpp: high nibble is
    the left pixel). Value 0 = paper, max = full ink.

Rasterization: Pillow at 4x supersampling, glyph em scaled to 0.94 of
the cell and baseline at 0.82 of the cell height (CJK ink then fits
the square cell while punctuation keeps its designed position inside
the em box), downscaled with LANCZOS and quantized to 2**bpp grey
levels. Advance is the source font's own advance scaled the same
way, except full-width glyphs advance exactly px.

Charset ``gb2312`` = GB2312 symbols (682) + level-1 hanzi (3755) +
level-2 hanzi (3008) + ASCII printable + full-width forms
U+FF01..U+FF5E + a small extra punctuation set (incl. the
missing-glyph box U+25A1). ``--books DIR`` additionally scans *.txt
for used chars. ``common3500`` is level-1 hanzi only (3755; no
authoritative common-char table ships with this repo, counts are
recorded in the manifest either way).

Usage:
  font_subset.py --font NotoSansCJKsc-Regular.otf --px 16 --bpp 4 \
      --out assets/font/font16.bin
"""

import argparse
import binascii
import hashlib
import json
import math
import struct
import sys
from pathlib import Path

MAGIC = b"FQF1"
VERSION = 1
HEADER_LEN = 32
INDEX_ENTRY = struct.Struct("<IIBBH")
HEADER = struct.Struct("<4sHHBBHIIIII")
SUPERSAMPLE = 4
EM_SCALE = 0.94
BASELINE_FRAC = 0.82
EXTRA_CHARS = (
    "□•·…—–‘’“”〈〉《》「」『』【】〔〕％‰℃℉←→↑↓★☆○●◎◇◆■▲▼"
    "※†‡§¶©®™°±×÷≤≥≠≈∞√π　"
)


def gb2312_parts() -> tuple[set[str], set[str], set[str]]:
    """GB2312 chars split into symbols / level-1 hanzi / level-2 hanzi."""
    symbols, level1, level2 = set(), set(), set()
    for lead in range(0xA1, 0xF8):
        qu = lead - 0xA0
        for trail in range(0xA1, 0xFF):
            try:
                ch = bytes([lead, trail]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if qu <= 15:
                symbols.add(ch)
            elif qu <= 55:
                level1.add(ch)
            else:
                level2.add(ch)
    return symbols, level1, level2


def build_charset(name: str, books: str | None) -> tuple[set[str], dict[str, int]]:
    counts: dict[str, int] = {}
    chars: set[str] = set()
    if name in ("gb2312", "common3500"):
        symbols, level1, level2 = gb2312_parts()
        chars |= symbols | level1
        counts["gb2312_symbols"] = len(symbols)
        counts["gb2312_level1_hanzi"] = len(level1)
        if name == "gb2312":
            chars |= level2
            counts["gb2312_level2_hanzi"] = len(level2)
        else:
            counts["gb2312_level2_hanzi"] = 0
    ascii_chars = {chr(c) for c in range(0x20, 0x7F)}
    fullwidth = {chr(c) for c in range(0xFF01, 0xFF5F)}
    chars |= ascii_chars | fullwidth | set(EXTRA_CHARS)
    counts["ascii_printable"] = len(ascii_chars)
    counts["fullwidth_forms"] = len(fullwidth)
    counts["extra_punctuation"] = len(set(EXTRA_CHARS))
    if books:
        book_chars: set[str] = set()
        for path in sorted(Path(books).rglob("*.txt")):
            text = path.read_bytes().decode("utf-8", errors="ignore")
            book_chars |= {c for c in text if not c.isspace() and ord(c) >= 0x20}
        counts["book_chars_total"] = len(book_chars)
        counts["book_chars_added"] = len(book_chars - chars)
        chars |= book_chars
    return chars, counts


def pack_row(values: list[int], bpp: int) -> bytes:
    per_byte = 8 // bpp
    out = bytearray()
    for i in range(0, len(values), per_byte):
        byte = 0
        for j, v in enumerate(values[i : i + per_byte]):
            byte |= v << (8 - bpp * (j + 1))
        out.append(byte)
    return bytes(out)


def rasterize(font_path: str, font_index: int, chars: list[str], px: int, bpp: int):
    from PIL import Image, ImageDraw, ImageFont

    ss = SUPERSAMPLE
    canvas = px * ss
    font_size = round(canvas * EM_SCALE)
    font = ImageFont.truetype(font_path, size=font_size, index=font_index)
    ascent, _descent = font.getmetrics()
    baseline = round(canvas * BASELINE_FRAC)
    x_off = (canvas - font_size) / 2
    levels = (1 << bpp) - 1
    glyphs = []
    for ch in chars:
        img = Image.new("L", (canvas, canvas), 0)
        draw = ImageDraw.Draw(img)
        draw.text((x_off, baseline - ascent), ch, font=font, fill=255, anchor="la")
        small = img.resize((px, px), Image.LANCZOS)
        pixels = list(small.getdata())
        bitmap = bytearray()
        for y in range(px):
            row = [round(pixels[y * px + x] / 255 * levels) for x in range(px)]
            bitmap += pack_row(row, bpp)
        advance_src = font.getlength(ch)
        if advance_src >= font_size * 0.99:
            advance = px
        else:
            advance = max(1, min(px, math.ceil(advance_src / ss)))
        glyphs.append((ord(ch), advance, bytes(bitmap)))
    return glyphs


def source_cmap(font_path: str, font_index: int) -> set[int]:
    from fontTools.ttLib import TTFont

    font = TTFont(font_path, fontNumber=font_index, lazy=True)
    cmap = font.getBestCmap()
    font.close()
    return set(cmap.keys())


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--font", required=True, help="source TTF/OTF/TTC font path")
    p.add_argument("--font-index", type=int, default=0, help="TTC face index")
    p.add_argument("--charset", choices=["gb2312", "common3500", "none"],
                   default="gb2312", help="base character set")
    p.add_argument("--books", help="directory of book .txt files to scan")
    p.add_argument("--px", type=int, default=20, help="glyph pixel size")
    p.add_argument("--bpp", type=int, choices=[1, 2, 4], default=4,
                   help="bits per pixel")
    p.add_argument("--out", required=True, help="output .bin path")
    p.add_argument("--source-url", default="", help="recorded in manifest")
    p.add_argument("--dry-run", action="store_true", help="print plan and exit")
    return p.parse_args()


def main() -> int:
    args = parse_args()
    if not (8 <= args.px <= 64):
        print(f"error: --px {args.px} outside 8..=64", file=sys.stderr)
        return 2
    chars, counts = build_charset(args.charset, args.books)
    print(f"charset {args.charset}: {len(chars)} chars {counts}")
    print(f"glyph {args.px}px {args.bpp}bpp -> {args.out}")
    if args.dry_run:
        print("dry-run: nothing written.")
        return 0

    cmap = source_cmap(args.font, args.font_index)
    missing = sorted(c for c in chars if ord(c) not in cmap)
    present = sorted((c for c in chars if ord(c) in cmap), key=ord)
    if missing:
        print(f"warning: {len(missing)} chars absent from source font: "
              f"{''.join(missing[:40])}")
    if "□" not in present:
        print("error: missing-glyph box U+25A1 absent from source font",
              file=sys.stderr)
        return 2

    glyphs = rasterize(args.font, args.font_index, present, args.px, args.bpp)
    glyph_bytes = len(glyphs[0][2])
    assert all(len(g[2]) == glyph_bytes for g in glyphs)
    index = bytearray()
    bitmaps = bytearray()
    for i, (cp, advance, bitmap) in enumerate(glyphs):
        index += INDEX_ENTRY.pack(cp, i * glyph_bytes, advance, 0, 0)
        bitmaps += bitmap
    bitmap_offset = HEADER_LEN + len(index)
    crc = binascii.crc32(index + bitmaps) & 0xFFFFFFFF
    header = HEADER.pack(MAGIC, VERSION, HEADER_LEN, args.px, args.bpp, 0,
                         len(glyphs), HEADER_LEN, bitmap_offset,
                         glyph_bytes, crc)
    assert len(header) == HEADER_LEN
    blob = header + index + bitmaps

    out = Path(args.out)
    out.parent.mkdir(parents=True, exist_ok=True)
    out.write_bytes(blob)

    # Round-trip self-check: re-read and verify header/index invariants.
    data = out.read_bytes()
    magic, ver, hlen, px, bpp, _r, count, ioff, boff, gbytes, crc2 = \
        HEADER.unpack(data[:HEADER_LEN])
    assert (magic, ver, hlen, px, bpp) == (MAGIC, VERSION, HEADER_LEN,
                                           args.px, args.bpp)
    assert len(data) == boff + count * gbytes
    assert binascii.crc32(data[ioff:]) & 0xFFFFFFFF == crc2
    cps = [INDEX_ENTRY.unpack_from(data, ioff + i * INDEX_ENTRY.size)[0]
           for i in range(count)]
    assert cps == sorted(cps) and len(set(cps)) == count

    font_bytes = Path(args.font).read_bytes()
    manifest = {
        "format": "FQF1",
        "format_version": VERSION,
        "px": args.px,
        "bpp": args.bpp,
        "glyph_count": count,
        "glyph_bytes": gbytes,
        "blob_bytes": len(blob),
        "blob_sha256": hashlib.sha256(blob).hexdigest(),
        "charset": args.charset,
        "charset_counts": counts,
        "charset_total_requested": len(chars),
        "missing_from_source": missing,
        "rasterize": {
            "supersample": SUPERSAMPLE,
            "em_scale": EM_SCALE,
            "baseline_frac": BASELINE_FRAC,
            "quantize": f"{1 << args.bpp} grey levels, round-to-nearest",
        },
        "source_font": {
            "file": Path(args.font).name,
            "index": args.font_index,
            "sha256": hashlib.sha256(font_bytes).hexdigest(),
            "url": args.source_url,
            "license": "SIL Open Font License 1.1 (see LICENSE-OFL.txt)",
        },
        "generated_by": "sim/tools/font_subset.py",
    }
    manifest_path = out.with_suffix(".json")
    manifest_path.write_text(
        json.dumps(manifest, ensure_ascii=False, indent=2) + "\n",
        encoding="utf-8")
    print(f"wrote {out} ({len(blob)} bytes, {count} glyphs) + {manifest_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
