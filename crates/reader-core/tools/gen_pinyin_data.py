#!/usr/bin/env python3
"""Generate `src/pinyin_data.rs` for the lightweight pinyin IME.

Data sources (no code was borrowed; only data values are transformed
into the compact tables below):

1. Unicode Unihan Database, `Unihan_Readings.txt`
   (https://www.unicode.org/Public/UCD/latest/ucd/Unihan.zip)
   Fields used: `kMandarin` (primary reading), `kHanyuPinlu`
   (readings with frequency counts, used to split a character's
   weight across its polyphonic readings) and `kXHC1983`
   (additional readings, kept at a heavily discounted weight).
   License: Unicode License V3 (https://www.unicode.org/license.txt).
   Copyright (c) 1991-2026 Unicode, Inc. Permission is granted to use,
   copy, modify, merge, publish, distribute and/or sell copies of the
   data files, provided the copyright and permission notice appear in
   copies or associated documentation; the generated file carries it.

2. jieba `dict.txt` single-character frequencies, used only as the
   character-frequency weight that orders candidates
   (https://github.com/fxsjy/jieba/blob/master/jieba/dict.txt).
   License: MIT. Copyright (c) 2013 Sun Junyi. The generated file
   carries the MIT copyright and permission notice.

Character set: every GB2312 hanzi (level 1 + level 2, 6763 chars),
i.e. exactly the hanzi part of the bitmap-font subset, so anything
the IME can produce can also be drawn. GB2312 code points are
enumerated with Python's built-in `gb2312` codec (the encoding table
itself is a published standard, GB/T 2312).

Weight of one (char, syllable) entry, higher = earlier candidate:
  * reading present in kHanyuPinlu: jieba_freq * pinlu_count/total
  * kMandarin reading of a char with no kHanyuPinlu data:
    full jieba_freq for the first reading, 5% (capped) for later ones
  * any other reading (kXHC1983-only, or kMandarin reading absent
    from kHanyuPinlu): 0.5% of jieba_freq, capped, so obscure
    readings (e.g. 万 mò, 说 yuè) sink to the end of their syllable
Weights are stored quantised to one byte: round(log10(w + 1) * 32).

Usage:
  python3 gen_pinyin_data.py [--unihan Unihan.zip]
                             [--jieba-dict dict.txt]
                             [--out ../src/pinyin_data.rs]
Without --unihan/--jieba-dict the files are downloaded to a cache
directory next to this script (tools/.cache/, not committed).
Run `cargo fmt` after regenerating; the generator's own line
wrapping is close to, but not exactly, rustfmt's.
"""

import argparse
import collections
import math
import re
import sys
import unicodedata
import urllib.request
import zipfile
from pathlib import Path

UNIHAN_URL = "https://www.unicode.org/Public/UCD/latest/ucd/Unihan.zip"
JIEBA_DICT_URL = "https://raw.githubusercontent.com/fxsjy/jieba/master/jieba/dict.txt"


def download(url: str, dest: Path) -> Path:
    if not dest.exists():
        dest.parent.mkdir(parents=True, exist_ok=True)
        print(f"downloading {url} -> {dest}", file=sys.stderr)
        urllib.request.urlretrieve(url, dest)
    return dest


def toneless(reading: str) -> str:
    """Strip tone marks; ü becomes v (so 绿 lǜ -> "lv", 女 nǚ -> "nv")."""
    out = []
    for ch in unicodedata.normalize("NFD", reading.lower()):
        if ch == "\u0308" and out and out[-1] == "u":  # diaeresis on u
            out[-1] = "v"
        elif unicodedata.combining(ch):
            continue
        else:
            out.append(ch)
    return "".join(out)


def gb2312_hanzi():
    """All GB2312 hanzi as (char, level, gb_order). Level 1 = qu 16-55."""
    result = []
    order = 0
    for lead in range(0xB0, 0xF8):
        for trail in range(0xA1, 0xFF):
            try:
                ch = bytes([lead, trail]).decode("gb2312")
            except UnicodeDecodeError:
                continue
            if len(ch) == 1 and "\u4e00" <= ch <= "\u9fff":
                level = 1 if lead - 0xA0 <= 55 else 2
                result.append((ch, level, order))
                order += 1
    return result


def parse_unihan(path: Path):
    mandarin, pinlu, xhc = {}, {}, {}
    version = "unknown"
    with zipfile.ZipFile(path) as zf:
        text = zf.read("Unihan_Readings.txt").decode("utf-8")
    for line in text.splitlines():
        if line.startswith("# Unicode Version"):
            version = line.split()[-1]
            continue
        if not line or line.startswith("#"):
            continue
        codepoint, field, value = line.split("\t")
        ch = chr(int(codepoint[2:], 16))
        if field == "kMandarin":
            mandarin[ch] = value.split()
        elif field == "kHanyuPinlu":
            counts = collections.Counter()
            for reading, count in re.findall(r"([^\s(]+)\((\d+)\)", value):
                counts[toneless(reading)] += int(count)
            pinlu[ch] = counts
        elif field == "kXHC1983":
            xhc[ch] = [part.split(":", 1)[-1] for part in value.split()]
    return mandarin, pinlu, xhc, version


def parse_jieba_freq(path: Path):
    freq = {}
    for line in path.read_text(encoding="utf-8").splitlines():
        parts = line.split()
        if len(parts) >= 2 and len(parts[0]) == 1:
            freq[parts[0]] = int(parts[1])
    return freq


def build_entries(hanzi, mandarin, pinlu, xhc, freq):
    """Return {syllable: [(weight, char), ...]} sorted best-first."""
    by_syllable = collections.defaultdict(list)
    for ch, level, gb_order in hanzi:
        if ch not in mandarin:
            raise SystemExit(f"no kMandarin reading for {ch!r}; refusing to guess")
        jieba_freq = freq.get(ch, 3)
        pinlu_counts = pinlu.get(ch, {})
        pinlu_total = sum(pinlu_counts.values())

        # reading -> (source, index); later sources do not overwrite
        # a stronger one, except kHanyuPinlu which is authoritative.
        readings = {}
        for idx, reading in enumerate(mandarin[ch]):
            readings.setdefault(toneless(reading), ("mandarin", idx))
        for syllable in pinlu_counts:
            readings[syllable] = ("pinlu", 0)
        for reading in xhc.get(ch, []):
            readings.setdefault(toneless(reading), ("xhc", 0))

        for syllable, (source, idx) in readings.items():
            if not re.fullmatch(r"[a-z]+", syllable):
                raise SystemExit(f"unexpected syllable {syllable!r} for {ch!r}")
            if source == "pinlu":
                weight = jieba_freq * pinlu_counts[syllable] / pinlu_total
            elif source == "mandarin" and not pinlu_counts and idx == 0:
                weight = float(jieba_freq)
            elif source == "mandarin" and not pinlu_counts:
                weight = min(jieba_freq * 0.05, 2000.0)
            else:  # obscure reading: keep it, but sink it
                weight = min(jieba_freq * 0.005, 300.0)
            by_syllable[syllable].append((max(weight, 0.1), ch, level, gb_order))

    for syllable, entries in by_syllable.items():
        # Deterministic: weight desc, GB2312 level, GB2312 code order.
        entries.sort(key=lambda e: (-e[0], e[2], e[3]))
        by_syllable[syllable] = [(w, ch) for w, ch, _, _ in entries]
    return by_syllable


def quantise(weight: float) -> int:
    return max(0, min(255, round(math.log10(weight + 1.0) * 32)))


def rust_str_chunks(text: str, per_line: int, indent: str = "    "):
    lines = []
    for i in range(0, len(text), per_line):
        chunk = text[i : i + per_line].replace("\\", "\\\\").replace('"', '\\"')
        lines.append(f'{indent}"{chunk}",')
    return lines


def rust_u16_array(values, per_line: int = 16):
    lines = []
    for i in range(0, len(values), per_line):
        lines.append("    " + " ".join(f"{v}," for v in values[i : i + per_line]))
    return lines


def rust_byte_string(values, per_line: int = 24):
    # One byte-string literal; backslash-newline continuation skips
    # the following whitespace (concat_bytes! is still unstable).
    chunks = [
        "".join(f"\\x{v:02x}" for v in values[i : i + per_line])
        for i in range(0, len(values), per_line)
    ]
    lines = [f'    b"{chunks[0]}\\']
    lines.extend(f"    {chunk}\\" for chunk in chunks[1:-1])
    lines.append(f'    {chunks[-1]}"')
    return lines


HEADER = """\
//! Compact pinyin candidate table. GENERATED by
//! `tools/gen_pinyin_data.py` — do not edit by hand; rerun the
//! generator and then `cargo fmt` instead.
//!
//! Layout: syllables are sorted and concatenated into
//! [`SYLLABLE_BLOB`] with byte offsets in [`SYLLABLE_OFFSETS`].
//! For syllable `i`, its candidate characters (best first) are
//! entries `ENTRY_OFFSETS[i]..ENTRY_OFFSETS[i + 1]` of
//! [`ENTRY_CHARS`] (every char is 3-byte UTF-8) with quantised
//! frequency weights in [`ENTRY_WEIGHTS`].
//!
//! Data sources and licences (see the generator for details):
//!
//! - Readings: Unicode Unihan Database `Unihan_Readings.txt`
//!   (fields `kMandarin`, `kHanyuPinlu`, `kXHC1983`), Unicode
//!   {version}. Unicode License V3
//!   <https://www.unicode.org/license.txt>: Copyright (c)
//!   1991-2026 Unicode, Inc. Permission is hereby granted, free of
//!   charge, to any person obtaining a copy of data files and any
//!   associated documentation (the "Data Files") or software and
//!   associated documentation (the "Software") to deal in the Data
//!   Files or Software without restriction, including without
//!   limitation the rights to use, copy, modify, merge, publish,
//!   distribute, and/or sell copies of the Data Files or Software,
//!   and to permit persons to whom the Data Files or Software are
//!   furnished to do so, provided that either (a) this copyright
//!   and permission notice appear with all copies of the Data Files
//!   or Software, or (b) this copyright and permission notice
//!   appear in associated Documentation. THE DATA FILES AND
//!   SOFTWARE ARE PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
//!   EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
//!   WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
//!   PURPOSE AND NONINFRINGEMENT OF THIRD PARTY RIGHTS.
//! - Candidate ordering weights: single-character frequencies from
//!   jieba `dict.txt` <https://github.com/fxsjy/jieba>. MIT
//!   License: Copyright (c) 2013 Sun Junyi. Permission is hereby
//!   granted, free of charge, to any person obtaining a copy of
//!   this software and associated documentation files (the
//!   "Software"), to deal in the Software without restriction,
//!   including without limitation the rights to use, copy, modify,
//!   merge, publish, distribute, sublicense, and/or sell copies of
//!   the Software, and to permit persons to whom the Software is
//!   furnished to do so, subject to the following conditions: the
//!   above copyright notice and this permission notice shall be
//!   included in all copies or substantial portions of the Software.
//!   THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY
//!   KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE
//!   WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR
//!   PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR
//!   COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
//!   LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR
//!   OTHERWISE, ARISING OUT OF OR IN CONNECTION WITH THE SOFTWARE
//!   OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.
//! - Character set: all GB2312 hanzi (level 1 + level 2), matching
//!   the bitmap-font subset. Tones are stripped and ü is written
//!   `v` (绿 = `lv`, 女 = `nv`).
"""


def emit(by_syllable, char_count, unihan_version):
    syllables = sorted(by_syllable)
    syllable_blob = "".join(syllables)
    syllable_offsets, pos = [], 0
    for s in syllables:
        syllable_offsets.append(pos)
        pos += len(s)
    syllable_offsets.append(pos)

    entry_chars, entry_weights, entry_offsets = [], [], []
    for s in syllables:
        entry_offsets.append(len(entry_chars))
        for weight, ch in by_syllable[s]:
            assert len(ch.encode("utf-8")) == 3, f"{ch!r} is not 3-byte UTF-8"
            entry_chars.append(ch)
            entry_weights.append(quantise(weight))
    entry_offsets.append(len(entry_chars))
    entry_chars = "".join(entry_chars)

    assert syllable_offsets[-1] < 65536 and entry_offsets[-1] < 65536

    out = [HEADER.format(version=unihan_version)]
    out.append(f"pub(crate) const SYLLABLE_COUNT: usize = {len(syllables)};")
    out.append(f"pub(crate) const CHAR_COUNT: usize = {char_count};")
    out.append(f"pub(crate) const ENTRY_COUNT: usize = {len(entry_weights)};")
    out.append("")
    out.append("pub(crate) const SYLLABLE_BLOB: &str = concat!(")
    out.extend(rust_str_chunks(syllable_blob, 72))
    out.append(");")
    out.append("")
    out.append("pub(crate) const SYLLABLE_OFFSETS: &[u16] = &[")
    out.extend(rust_u16_array(syllable_offsets))
    out.append("];")
    out.append("")
    out.append("pub(crate) const ENTRY_OFFSETS: &[u16] = &[")
    out.extend(rust_u16_array(entry_offsets))
    out.append("];")
    out.append("")
    out.append("pub(crate) const ENTRY_CHARS: &str = concat!(")
    out.extend(rust_str_chunks(entry_chars, 60))
    out.append(");")
    out.append("")
    out.append("pub(crate) const ENTRY_WEIGHTS: &[u8] =")
    out.extend(rust_byte_string(entry_weights))
    out.append(";")
    out.append("")
    return "\n".join(out), {
        "syllables": len(syllables),
        "chars": char_count,
        "entries": len(entry_weights),
        "syllable_blob_bytes": len(syllable_blob.encode()),
        "entry_chars_bytes": len(entry_chars.encode()),
        "entry_weights_bytes": len(entry_weights),
        "offsets_bytes": 2 * (len(syllable_offsets) + len(entry_offsets)),
    }


def main():
    here = Path(__file__).resolve().parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--unihan", type=Path, help="path to Unihan.zip")
    parser.add_argument("--jieba-dict", type=Path, help="path to jieba dict.txt")
    parser.add_argument(
        "--out", type=Path, default=here.parent / "src" / "pinyin_data.rs"
    )
    args = parser.parse_args()

    cache = here / ".cache"
    unihan = args.unihan or download(UNIHAN_URL, cache / "Unihan.zip")
    jieba = args.jieba_dict or download(JIEBA_DICT_URL, cache / "jieba_dict.txt")

    hanzi = gb2312_hanzi()
    mandarin, pinlu, xhc, version = parse_unihan(unihan)
    freq = parse_jieba_freq(jieba)
    by_syllable = build_entries(hanzi, mandarin, pinlu, xhc, freq)

    # Sanity checks: if an upstream change breaks these, fail loudly
    # instead of silently shipping a worse table.
    def first(syllable):
        return by_syllable[syllable][0][1]

    assert first("de") == "的", first("de")
    assert first("shi") == "是", first("shi")
    assert first("zhong") == "中", first("zhong")
    assert first("wo") == "我", first("wo")
    assert "长" in [c for _, c in by_syllable["chang"]]
    assert "长" in [c for _, c in by_syllable["zhang"]]
    assert "行" in [c for _, c in by_syllable["hang"]]
    assert "绿" in [c for _, c in by_syllable["lv"]]
    assert "女" in [c for _, c in by_syllable["nv"]]

    text, stats = emit(by_syllable, len(hanzi), version)
    args.out.write_text(text, encoding="utf-8")
    rodata = (
        stats["syllable_blob_bytes"]
        + stats["entry_chars_bytes"]
        + stats["entry_weights_bytes"]
        + stats["offsets_bytes"]
    )
    print(f"wrote {args.out} ({len(text.encode())} bytes source)")
    print(
        "syllables={syllables} chars={chars} entries={entries} "
        "estimated rodata={rodata} bytes".format(rodata=rodata, **stats)
    )


if __name__ == "__main__":
    main()
