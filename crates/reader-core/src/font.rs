//! Bitmap-font blob reader (`FQF1` format, see `docs/font-subset.md`
//! and `sim/tools/font_subset.py` for the producer side).
//!
//! The blob is a 32-byte header, a codepoint-sorted 12-byte-per-glyph
//! index (binary search, no allocation) and fixed-size square glyph
//! cells packed MSB-first at 1/2/4 bits per pixel. This module only
//! *reads* a blob the caller owns (TF card buffer, `include_bytes!`
//! fallback in Flash, sim asset file); it never copies glyph data.
//!
//! Missing glyphs follow the [`crate::glyph`] policy: [`BitmapFont::resolve`]
//! returns the `□` glyph (else `?`, else `None`) and increments a
//! [`MissingGlyphCounter`] so the UI/import log can report how much
//! text the font cannot show. Layout whitespace (`\n\r\t` and space)
//! is exempt from counting, matching
//! [`crate::glyph::apply_missing_glyph_fallback`].
//!
//! Pure logic, no external code borrowed. Glyph bitmaps themselves are
//! rasterized from Noto Sans CJK SC (SIL OFL 1.1) by the subset tool.

use crate::glyph::{GlyphSet, FALLBACK_GLYPH, MISSING_GLYPH};

pub const FONT_MAGIC: &[u8; 4] = b"FQF1";
pub const FONT_FORMAT_VERSION: u16 = 1;
const HEADER_LEN: usize = 32;
const INDEX_ENTRY_LEN: usize = 12;

/// Why a blob was rejected. Every variant is a data problem (wrong
/// file, truncated copy, version skew), never a panic: firmware must
/// fall back to the built-in font instead of crashing on a bad TF file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontError {
    TooShort,
    BadMagic,
    UnsupportedVersion(u16),
    BadHeaderLen(u16),
    BadPx(u8),
    BadBpp(u8),
    /// Index/bitmap offsets or lengths run past the end of the blob.
    Truncated,
    /// Index codepoints are not strictly increasing, so binary search
    /// would silently miss glyphs.
    IndexNotSorted,
    BadCrc {
        expected: u32,
        actual: u32,
    },
}

fn u16le(data: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([data[at], data[at + 1]])
}

fn u32le(data: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]])
}

/// Counts missing-glyph occurrences while rendering/importing.
/// Distinct-kind tracking lives in
/// [`crate::glyph::apply_missing_glyph_fallback`]; this is the cheap
/// per-draw counter the firmware logs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MissingGlyphCounter {
    pub missing_count: usize,
}

impl MissingGlyphCounter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.missing_count = 0;
    }
}

/// One glyph: advance width plus its packed bitmap, borrowed from the
/// blob. `pixel(x, y)` returns the grey level `0..=max_level()`.
#[derive(Debug, Clone, Copy)]
pub struct Glyph<'a> {
    pub advance: u8,
    pub px: u8,
    pub bpp: u8,
    bitmap: &'a [u8],
}

impl Glyph<'_> {
    pub fn max_level(&self) -> u8 {
        (1u8 << self.bpp) - 1
    }

    pub fn row_bytes(&self) -> usize {
        (usize::from(self.px) * usize::from(self.bpp)).div_ceil(8)
    }

    /// Grey level at cell coordinates; out-of-cell reads are 0 (paper)
    /// so scaled blitters can sample edges without their own checks.
    pub fn pixel(&self, x: u8, y: u8) -> u8 {
        if x >= self.px || y >= self.px {
            return 0;
        }
        // bpp ∈ {1,2,4}，除法/取模换移位掩码，结果严格一致。
        let bit = usize::from(y) * self.row_bytes() * 8 + usize::from(x) * usize::from(self.bpp);
        let byte = self.bitmap[bit >> 3];
        let shift = 8 - usize::from(self.bpp) - (bit & 7);
        (byte >> shift) & self.max_level()
    }

    /// True when the glyph has any ink (space and full-width space do
    /// not; a present-but-blank glyph is not a missing glyph).
    pub fn has_ink(&self) -> bool {
        self.bitmap.iter().any(|&b| b != 0)
    }

    /// Unpack one cell row into `out` as grey levels `0..=max_level()`,
    /// returning how many were written (`min(px, out.len())`; rows at
    /// or past `px` unpack as paper). Identity-scale blitting (request
    /// size == tier size, the reading-page common case) walks rows
    /// with this instead of per-pixel [`Glyph::pixel`] + bilinear
    /// float math: one pass over the packed bytes, integer only.
    /// Values are exactly `pixel(x, y)` per column (tested).
    pub fn unpack_row(&self, y: u8, out: &mut [u8]) -> usize {
        let n = usize::from(self.px).min(out.len());
        if y >= self.px {
            out[..n].fill(0);
            return n;
        }
        let row = &self.bitmap[usize::from(y) * self.row_bytes()..];
        let mut x = 0usize;
        match self.bpp {
            4 => {
                for &byte in row {
                    if x >= n {
                        break;
                    }
                    out[x] = byte >> 4;
                    x += 1;
                    if x < n {
                        out[x] = byte & 0x0F;
                        x += 1;
                    }
                }
            }
            2 => {
                for &byte in row {
                    for shift in [6, 4, 2, 0] {
                        if x >= n {
                            break;
                        }
                        out[x] = (byte >> shift) & 0x03;
                        x += 1;
                    }
                    if x >= n {
                        break;
                    }
                }
            }
            _ => {
                // 1bpp (parse guarantees bpp ∈ {1,2,4}).
                for &byte in row {
                    for shift in (0..8).rev() {
                        if x >= n {
                            break;
                        }
                        out[x] = (byte >> shift) & 0x01;
                        x += 1;
                    }
                    if x >= n {
                        break;
                    }
                }
            }
        }
        n
    }

    /// Alpha `0..=255` for a grey `level`, integer form of the
    /// renderers' `(level / max_level * 255) as u16`: identical for
    /// every level at bpp 1/2/4 (max 1/3/15 divide 255 exactly;
    /// tested against the float formula).
    pub fn alpha(&self, level: u8) -> u16 {
        u16::from(level) * 255 / u16::from(self.max_level())
    }
}

/// A parsed bitmap font borrowing its blob.
#[derive(Debug, Clone, Copy)]
pub struct BitmapFont<'a> {
    data: &'a [u8],
    px: u8,
    bpp: u8,
    glyph_count: usize,
    bitmap_offset: usize,
    glyph_bytes: usize,
    crc32: u32,
}

impl<'a> BitmapFont<'a> {
    /// Parse and validate the header, bounds and index ordering.
    /// CRC is *not* checked here (bitwise CRC over megabytes on the
    /// ESP32-S3 is a deliberate, separate step): call
    /// [`BitmapFont::verify_crc`] when loading from TF.
    pub fn parse(data: &'a [u8]) -> Result<Self, FontError> {
        if data.len() < HEADER_LEN {
            return Err(FontError::TooShort);
        }
        if &data[0..4] != FONT_MAGIC {
            return Err(FontError::BadMagic);
        }
        let version = u16le(data, 4);
        if version != FONT_FORMAT_VERSION {
            return Err(FontError::UnsupportedVersion(version));
        }
        let header_len = u16le(data, 6);
        if usize::from(header_len) != HEADER_LEN {
            return Err(FontError::BadHeaderLen(header_len));
        }
        let px = data[8];
        if !(8..=64).contains(&px) {
            return Err(FontError::BadPx(px));
        }
        let bpp = data[9];
        if !matches!(bpp, 1 | 2 | 4) {
            return Err(FontError::BadBpp(bpp));
        }
        let glyph_count = u32le(data, 12) as usize;
        let index_offset = u32le(data, 16) as usize;
        let bitmap_offset = u32le(data, 20) as usize;
        let glyph_bytes = u32le(data, 24) as usize;
        let crc32 = u32le(data, 28);
        let row_bytes = (usize::from(px) * usize::from(bpp)).div_ceil(8);
        if index_offset != HEADER_LEN
            || glyph_bytes != row_bytes * usize::from(px)
            || bitmap_offset != HEADER_LEN + glyph_count * INDEX_ENTRY_LEN
            || data.len() < bitmap_offset + glyph_count * glyph_bytes
        {
            return Err(FontError::Truncated);
        }
        let font = Self {
            data,
            px,
            bpp,
            glyph_count,
            bitmap_offset,
            glyph_bytes,
            crc32,
        };
        // Binary search invariant; one linear pass at load is cheap
        // next to reading the blob off TF.
        let mut prev: Option<u32> = None;
        for i in 0..glyph_count {
            let cp = font.index_codepoint(i);
            if prev.is_some_and(|p| cp <= p) {
                return Err(FontError::IndexNotSorted);
            }
            prev = Some(cp);
        }
        Ok(font)
    }

    pub fn px(&self) -> u8 {
        self.px
    }

    pub fn bpp(&self) -> u8 {
        self.bpp
    }

    pub fn glyph_count(&self) -> usize {
        self.glyph_count
    }

    fn index_entry(&self, i: usize) -> &'a [u8] {
        let at = HEADER_LEN + i * INDEX_ENTRY_LEN;
        &self.data[at..at + INDEX_ENTRY_LEN]
    }

    fn index_codepoint(&self, i: usize) -> u32 {
        u32le(self.index_entry(i), 0)
    }

    /// Binary-search the sorted index for `c`.
    pub fn glyph(&self, c: char) -> Option<Glyph<'a>> {
        let cp = c as u32;
        let (mut lo, mut hi) = (0usize, self.glyph_count);
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            match self.index_codepoint(mid).cmp(&cp) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => {
                    let entry = self.index_entry(mid);
                    let offset = u32le(entry, 4) as usize;
                    let start = self.bitmap_offset + offset;
                    // Offset is producer-written; a corrupt blob must
                    // degrade to missing, not slice out of bounds.
                    let bitmap = self.data.get(start..start + self.glyph_bytes)?;
                    return Some(Glyph {
                        advance: entry[8],
                        px: self.px,
                        bpp: self.bpp,
                        bitmap,
                    });
                }
            }
        }
        None
    }

    pub fn contains(&self, c: char) -> bool {
        self.glyph(c).is_some()
    }

    /// Resolve `c` for drawing: the glyph itself, else `□`, else `?`,
    /// else `None`; missing occurrences increment `counter` (layout
    /// whitespace exempt, see module docs).
    pub fn resolve(&self, c: char, counter: &mut MissingGlyphCounter) -> Option<Glyph<'a>> {
        if let Some(glyph) = self.glyph(c) {
            return Some(glyph);
        }
        if !matches!(c, '\n' | '\r' | '\t' | ' ') {
            counter.missing_count += 1;
        }
        self.glyph(MISSING_GLYPH)
            .or_else(|| self.glyph(FALLBACK_GLYPH))
    }

    /// Advance of `c` after missing-glyph fallback (full cell width
    /// when even the box is absent, so layout never collapses).
    pub fn advance(&self, c: char) -> u32 {
        match self.glyph(c) {
            Some(glyph) => u32::from(glyph.advance),
            None => match self.glyph(MISSING_GLYPH) {
                Some(glyph) => u32::from(glyph.advance),
                None => u32::from(self.px),
            },
        }
    }

    /// [`BitmapFont::resolve`] + [`BitmapFont::advance`] in one index
    /// search: drawing a character needs both, and calling them
    /// separately binary-searches the 7552-entry index twice per
    /// character (three times on a miss). Semantics are exactly the
    /// pair of the two calls, including the quirks: a missing `c`
    /// counts (layout whitespace exempt), the drawn glyph falls back
    /// `□` then `?`, but the advance falls back to the box width
    /// only — full cell width when the box is absent, even if `?`
    /// is drawn. Tested against the separate calls.
    pub fn resolve_with_advance(
        &self,
        c: char,
        counter: &mut MissingGlyphCounter,
    ) -> (Option<Glyph<'a>>, u32) {
        if let Some(glyph) = self.glyph(c) {
            return (Some(glyph), u32::from(glyph.advance));
        }
        if !matches!(c, '\n' | '\r' | '\t' | ' ') {
            counter.missing_count += 1;
        }
        match self.glyph(MISSING_GLYPH) {
            Some(box_glyph) => (Some(box_glyph), u32::from(box_glyph.advance)),
            None => (self.glyph(FALLBACK_GLYPH), u32::from(self.px)),
        }
    }

    pub fn text_width(&self, text: &str) -> u32 {
        text.chars().map(|c| self.advance(c)).sum()
    }

    /// The exact character set of this font, for
    /// [`crate::glyph::apply_missing_glyph_fallback`] at import time.
    pub fn glyph_set(&self) -> GlyphSet {
        GlyphSet::from_chars(
            (0..self.glyph_count).filter_map(|i| char::from_u32(self.index_codepoint(i))),
        )
    }

    /// CRC-32 (IEEE, same as the producer's `binascii.crc32`) over
    /// index+bitmaps. Table-driven: the three TF tiers total
    /// ~4.92MB and the bitwise form cost an estimated 0.7–1.0s of
    /// boot time on the ESP32-S3; the 1KB const table in Flash buys
    /// that back at every boot. Values identical to the bitwise
    /// form (tested against a bitwise reference + known vector).
    pub fn verify_crc(&self) -> Result<(), FontError> {
        let actual = crc32_ieee(&self.data[HEADER_LEN..]);
        if actual == self.crc32 {
            Ok(())
        } else {
            Err(FontError::BadCrc {
                expected: self.crc32,
                actual,
            })
        }
    }
}

/// CRC-32 (IEEE 802.3, reflected, poly 0xEDB88320) of `data`,
/// table-driven. Same value as the producer's `binascii.crc32`.
pub fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc: u32 = 0xFFFF_FFFF;
    for &byte in data {
        crc = CRC32_TABLE[((crc ^ u32::from(byte)) & 0xFF) as usize] ^ (crc >> 8);
    }
    !crc
}

const CRC32_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut crc = i as u32;
        let mut bit = 0;
        while bit < 8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
            bit += 1;
        }
        table[i] = crc;
        i += 1;
    }
    table
};

#[cfg(test)]
mod tests {
    use super::*;
    use crate::glyph::{apply_missing_glyph_fallback, MissingGlyphPolicy};
    use alloc::vec::Vec;

    /// Build a synthetic blob: each glyph gets a diagonal of full ink
    /// plus its index in the first row, so pixel checks are exact.
    fn make_blob(px: u8, bpp: u8, chars: &[(char, u8)]) -> Vec<u8> {
        let row_bytes = (usize::from(px) * usize::from(bpp)).div_ceil(8);
        let glyph_bytes = row_bytes * usize::from(px);
        let mut sorted: Vec<(char, u8)> = chars.to_vec();
        sorted.sort_by_key(|&(c, _)| c as u32);
        let bitmap_offset = HEADER_LEN + sorted.len() * INDEX_ENTRY_LEN;
        let mut blob = alloc::vec![0u8; HEADER_LEN];
        blob[0..4].copy_from_slice(FONT_MAGIC);
        blob[4..6].copy_from_slice(&FONT_FORMAT_VERSION.to_le_bytes());
        blob[6..8].copy_from_slice(&(HEADER_LEN as u16).to_le_bytes());
        blob[8] = px;
        blob[9] = bpp;
        blob[12..16].copy_from_slice(&(sorted.len() as u32).to_le_bytes());
        blob[16..20].copy_from_slice(&(HEADER_LEN as u32).to_le_bytes());
        blob[20..24].copy_from_slice(&(bitmap_offset as u32).to_le_bytes());
        blob[24..28].copy_from_slice(&(glyph_bytes as u32).to_le_bytes());
        let max = (1u8 << bpp) - 1;
        for (i, &(c, advance)) in sorted.iter().enumerate() {
            blob.extend_from_slice(&(c as u32).to_le_bytes());
            blob.extend_from_slice(&((i * glyph_bytes) as u32).to_le_bytes());
            blob.push(advance);
            blob.push(0);
            blob.extend_from_slice(&[0, 0]);
        }
        for _ in &sorted {
            let mut bitmap = alloc::vec![0u8; glyph_bytes];
            for d in 0..px {
                let bit = usize::from(d) * row_bytes * 8 + usize::from(d) * usize::from(bpp);
                bitmap[bit / 8] |= max << (8 - usize::from(bpp) - (bit % 8));
            }
            blob.extend_from_slice(&bitmap);
        }
        // Fill CRC the same way the producer does.
        let font = BitmapFont {
            data: &blob,
            px,
            bpp,
            glyph_count: sorted.len(),
            bitmap_offset,
            glyph_bytes,
            crc32: 0,
        };
        let actual = match font.verify_crc() {
            Err(FontError::BadCrc { actual, .. }) => actual,
            other => panic!("expected BadCrc, got {other:?}"),
        };
        blob[28..32].copy_from_slice(&actual.to_le_bytes());
        blob
    }

    #[test]
    fn lookup_hit_miss_and_pixels_all_tiers() {
        for px in [16u8, 20, 24] {
            let blob = make_blob(px, 4, &[('中', px), ('A', px / 2), ('□', px)]);
            let font = BitmapFont::parse(&blob).unwrap();
            assert_eq!(font.px(), px);
            assert_eq!(font.bpp(), 4);
            assert_eq!(font.glyph_count(), 3);
            assert!(font.verify_crc().is_ok());
            let zhong = font.glyph('中').unwrap();
            assert_eq!(zhong.advance, px);
            assert_eq!(zhong.max_level(), 15);
            for d in 0..px {
                assert_eq!(zhong.pixel(d, d), 15, "px={px} diagonal {d}");
            }
            assert_eq!(zhong.pixel(1, 0), 0);
            assert_eq!(zhong.pixel(px, 0), 0, "out of cell reads paper");
            assert!(zhong.has_ink());
            assert_eq!(font.glyph('A').unwrap().advance, px / 2);
            assert!(font.contains('□'));
            assert!(!font.contains('龘'));
            assert!(font.glyph('龘').is_none());
        }
    }

    #[test]
    fn pixel_unpacking_1bpp_and_2bpp() {
        for bpp in [1u8, 2] {
            let blob = make_blob(16, bpp, &[('中', 16)]);
            let font = BitmapFont::parse(&blob).unwrap();
            let glyph = font.glyph('中').unwrap();
            assert_eq!(glyph.max_level(), (1u8 << bpp) - 1);
            assert_eq!(glyph.pixel(0, 0), glyph.max_level());
            assert_eq!(glyph.pixel(15, 15), glyph.max_level());
            assert_eq!(glyph.pixel(15, 0), 0);
        }
    }

    #[test]
    fn missing_resolves_to_box_and_counts() {
        let blob = make_blob(16, 4, &[('中', 16), ('□', 16), (' ', 4)]);
        let font = BitmapFont::parse(&blob).unwrap();
        let mut counter = MissingGlyphCounter::new();
        assert_eq!(font.resolve('中', &mut counter).unwrap().advance, 16);
        assert_eq!(counter.missing_count, 0);
        // 龘/😀 missing -> box glyph, counted each time.
        assert!(font.resolve('龘', &mut counter).is_some());
        assert!(font.resolve('😀', &mut counter).is_some());
        assert_eq!(counter.missing_count, 2);
        // Layout whitespace is exempt from counting.
        assert!(font.resolve('\n', &mut counter).is_some());
        assert_eq!(counter.missing_count, 2);
        counter.reset();
        assert_eq!(counter.missing_count, 0);
        // Width falls back to the box advance.
        assert_eq!(font.text_width("中龘 "), 16 + 16 + 4);
    }

    #[test]
    fn missing_without_box_falls_back_to_question_then_none() {
        let blob = make_blob(16, 4, &[('?', 8)]);
        let font = BitmapFont::parse(&blob).unwrap();
        let mut counter = MissingGlyphCounter::new();
        assert_eq!(font.resolve('中', &mut counter).unwrap().advance, 8);
        assert_eq!(counter.missing_count, 1);

        let blob = make_blob(16, 4, &[('中', 16)]);
        let font = BitmapFont::parse(&blob).unwrap();
        let mut counter = MissingGlyphCounter::new();
        assert!(font.resolve('龘', &mut counter).is_none());
        assert_eq!(counter.missing_count, 1);
        assert_eq!(font.advance('龘'), 16, "no box: full cell width");
    }

    /// Deterministic pseudo-random bitmap blob (pattern-filled cells)
    /// so unpack/alpha equivalence is checked on non-trivial data.
    fn make_pattern_blob(px: u8, bpp: u8, chars: &[(char, u8)]) -> Vec<u8> {
        let mut blob = make_blob(px, bpp, chars);
        let bitmap_offset = HEADER_LEN + chars.len() * INDEX_ENTRY_LEN;
        let mut state = 0x1234_5678u32;
        for byte in &mut blob[bitmap_offset..] {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            *byte = (state >> 24) as u8;
        }
        let crc = crc32_ieee(&blob[HEADER_LEN..]);
        blob[28..32].copy_from_slice(&crc.to_le_bytes());
        blob
    }

    #[test]
    fn unpack_row_and_alpha_match_pixel_and_float() {
        for px in [16u8, 20, 24] {
            for bpp in [1u8, 2, 4] {
                let blob = make_pattern_blob(px, bpp, &[('中', px), ('A', px / 2)]);
                let font = BitmapFont::parse(&blob).unwrap();
                assert!(font.verify_crc().is_ok());
                for ch in ['中', 'A'] {
                    let glyph = font.glyph(ch).unwrap();
                    let mut row = [0u8; 64];
                    for y in 0..px {
                        assert_eq!(glyph.unpack_row(y, &mut row), usize::from(px));
                        for x in 0..px {
                            assert_eq!(
                                row[usize::from(x)],
                                glyph.pixel(x, y),
                                "px={px} bpp={bpp} ({x},{y})"
                            );
                        }
                    }
                    // Row past the cell unpacks as paper; short `out`
                    // truncates.
                    assert_eq!(glyph.unpack_row(px, &mut row), usize::from(px));
                    assert!(row[..usize::from(px)].iter().all(|&v| v == 0));
                    let mut short = [0u8; 3];
                    assert_eq!(glyph.unpack_row(0, &mut short), 3);
                    assert_eq!(short[2], glyph.pixel(2, 0));
                    // Integer alpha == float formula for every level.
                    for level in 0..=glyph.max_level() {
                        let float_alpha =
                            (f32::from(level) / f32::from(glyph.max_level()) * 255.0) as u16;
                        assert_eq!(glyph.alpha(level), float_alpha, "bpp={bpp} level={level}");
                    }
                }
            }
        }
    }

    #[test]
    fn resolve_with_advance_matches_separate_calls() {
        // Box present, question-only, and neither: hit / miss /
        // whitespace paths must match resolve()+advance() exactly,
        // including counter increments.
        for chars in [
            &[('中', 16u8), ('□', 16), ('?', 8), (' ', 4)][..],
            &[('?', 8u8)][..],
            &[('中', 16u8)][..],
        ] {
            let blob = make_blob(16, 4, chars);
            let font = BitmapFont::parse(&blob).unwrap();
            for ch in ['中', '龘', '😀', ' ', '\n', '\t', '□', '?', 'A'] {
                let mut separate = MissingGlyphCounter::new();
                let want_glyph = font.resolve(ch, &mut separate).map(|g| g.advance);
                let want_advance = font.advance(ch);
                let mut combined = MissingGlyphCounter::new();
                let (glyph, advance) = font.resolve_with_advance(ch, &mut combined);
                assert_eq!(
                    glyph.map(|g| g.advance),
                    want_glyph,
                    "chars={chars:?} ch={ch}"
                );
                assert_eq!(advance, want_advance, "chars={chars:?} ch={ch}");
                assert_eq!(combined, separate, "chars={chars:?} ch={ch}");
            }
        }
    }

    #[test]
    fn crc32_table_matches_bitwise_reference() {
        fn bitwise(data: &[u8]) -> u32 {
            let mut crc: u32 = 0xFFFF_FFFF;
            for &byte in data {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    let mask = (crc & 1).wrapping_neg();
                    crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
                }
            }
            !crc
        }
        // Standard check vector.
        assert_eq!(crc32_ieee(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32_ieee(b""), 0);
        let mut state = 0xDEAD_BEEFu32;
        let mut data = Vec::new();
        for _ in 0..100_000 {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            data.push((state >> 24) as u8);
        }
        for len in [0usize, 1, 7, 255, 256, 4096, 100_000] {
            assert_eq!(crc32_ieee(&data[..len]), bitwise(&data[..len]), "len={len}");
        }
    }

    #[test]
    fn glyph_set_integrates_with_fallback() {
        let blob = make_blob(20, 4, &[('中', 20), ('文', 20), ('□', 20)]);
        let font = BitmapFont::parse(&blob).unwrap();
        let set = font.glyph_set();
        assert_eq!(set.char_count(), 3);
        let result = apply_missing_glyph_fallback("中文龘", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "中文□");
        assert_eq!(result.missing_count, 1);
    }

    #[test]
    fn parse_rejects_bad_blobs() {
        assert_eq!(BitmapFont::parse(&[]).unwrap_err(), FontError::TooShort);
        let mut blob = make_blob(16, 4, &[('中', 16)]);
        blob[0] = b'X';
        assert_eq!(BitmapFont::parse(&blob).unwrap_err(), FontError::BadMagic);

        let mut blob = make_blob(16, 4, &[('中', 16)]);
        blob[4..6].copy_from_slice(&99u16.to_le_bytes());
        assert_eq!(
            BitmapFont::parse(&blob).unwrap_err(),
            FontError::UnsupportedVersion(99)
        );

        let blob = make_blob(16, 4, &[('中', 16)]);
        let truncated = &blob[..blob.len() - 1];
        assert_eq!(
            BitmapFont::parse(truncated).unwrap_err(),
            FontError::Truncated
        );

        // Corrupt one bitmap byte: parse still ok, CRC catches it.
        let mut blob = make_blob(16, 4, &[('中', 16)]);
        let last = blob.len() - 1;
        blob[last] ^= 0xFF;
        let font = BitmapFont::parse(&blob).unwrap();
        assert!(matches!(font.verify_crc(), Err(FontError::BadCrc { .. })));

        // Swap two index entries: ordering invariant broken.
        let mut blob = make_blob(16, 4, &[('A', 8), ('中', 16)]);
        let (a, b) = (HEADER_LEN, HEADER_LEN + INDEX_ENTRY_LEN);
        for i in 0..INDEX_ENTRY_LEN {
            blob.swap(a + i, b + i);
        }
        assert_eq!(
            BitmapFont::parse(&blob).unwrap_err(),
            FontError::IndexNotSorted
        );
    }
}
