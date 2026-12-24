//! Missing-glyph fallback (缺字回退) for the on-device bitmap font.
//!
//! The firmware font covers a fixed character set (e.g. GB2312 level
//! 1+2 plus ASCII and common punctuation). Novel text will contain
//! characters outside it — rare name characters, emoji, traditional
//! forms. Before pagination/rendering, the caller runs the text through
//! [`apply_missing_glyph_fallback`] with the font's [`GlyphSet`]:
//! missing characters are replaced with `□` (U+25A1, the conventional
//! tofu box) or skipped, per [`MissingGlyphPolicy`], and counted so the
//! UI/import log can report how much of a book the font cannot show.
//!
//! Replacement chain, in case the box itself is missing from the font:
//! `□` if available, else `?` (U+003F) if available, else the character
//! is skipped. The fallback therefore never emits a character the font
//! cannot draw (whitespace controls excepted, see below).
//!
//! Whitespace controls (`\n`, `\r`, `\t`, and the ASCII space) always
//! pass through uncounted: they are layout, not glyphs, and dropping
//! `\n` would merge paragraphs. Everything else — including a literal
//! `□` in the source when the font lacks it — is checked and counted.
//!
//! Pure logic, no external code borrowed. Note this is a preprocessing
//! step: offsets in the returned text refer to the *fallback* text, so
//! run it before [`crate::book::parse_book`] / [`crate::layout::paginate`]
//! and treat the result as the canonical text (bookmarks then stay
//! consistent). Replacement preserves char count; skipping does not.

use alloc::{string::String, vec::Vec};

/// The conventional missing-glyph box, U+25A1.
pub const MISSING_GLYPH: char = '□';
/// Second-choice replacement when `□` itself is not in the font.
pub const FALLBACK_GLYPH: char = '?';

/// What to do with a character the font does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MissingGlyphPolicy {
    /// Replace with `□` (or `?`, or skip — see module docs). Default:
    /// preserves char count and shows the reader something is missing.
    #[default]
    Replace,
    /// Drop the character entirely.
    Skip,
}

/// The set of characters a font can draw, stored as sorted, merged
/// inclusive codepoint ranges. Build it from ranges and/or individual
/// characters; membership is a binary search, cheap enough to run over
/// a whole book on the ESP32-S3.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GlyphSet {
    /// Sorted by start, non-overlapping, non-adjacent (merged).
    ranges: Vec<(u32, u32)>,
}

impl GlyphSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build from inclusive ranges, e.g.
    /// `&[(' ', '~'), ('\u{4E00}', '\u{9FFF}')]`. Ranges may be given in
    /// any order and may overlap; reversed ranges (`start > end`) are
    /// normalised by swapping, so a typo degrades gracefully instead
    /// of panicking.
    pub fn from_ranges(ranges: &[(char, char)]) -> Self {
        let mut set = Self::new();
        for &(a, b) in ranges {
            set.insert_range(a, b);
        }
        set
    }

    /// Build from individual characters (e.g. the exact contents of a
    /// subsetted font). Adjacent codepoints merge into ranges.
    pub fn from_chars<I: IntoIterator<Item = char>>(chars: I) -> Self {
        let mut set = Self::new();
        for c in chars {
            set.insert_range(c, c);
        }
        set
    }

    /// Add one inclusive range, merging with neighbours. Insertion is
    /// O(ranges); build the set once at startup, not per book.
    pub fn insert_range(&mut self, a: char, b: char) {
        let (mut lo, mut hi) = (a as u32, b as u32);
        if lo > hi {
            core::mem::swap(&mut lo, &mut hi);
        }
        // First range that could overlap/touch [lo, hi]: end >= lo - 1.
        let start = self
            .ranges
            .partition_point(|&(_, end)| end.saturating_add(1) < lo);
        // Absorb every range starting at or before hi + 1.
        let mut end = start;
        while end < self.ranges.len() && self.ranges[end].0 <= hi.saturating_add(1) {
            lo = lo.min(self.ranges[end].0);
            hi = hi.max(self.ranges[end].1);
            end += 1;
        }
        self.ranges.splice(start..end, [(lo, hi)]);
    }

    pub fn insert(&mut self, c: char) {
        self.insert_range(c, c);
    }

    /// Can the font draw `c`? (Whitespace controls are *not* special
    /// here — this is the raw set; the fallback function exempts them.)
    pub fn contains(&self, c: char) -> bool {
        let cp = c as u32;
        let idx = self.ranges.partition_point(|&(start, _)| start <= cp);
        idx > 0 && cp <= self.ranges[idx - 1].1
    }

    pub fn is_empty(&self) -> bool {
        self.ranges.is_empty()
    }

    /// Number of merged ranges (diagnostics / memory estimate).
    pub fn range_count(&self) -> usize {
        self.ranges.len()
    }

    /// Total number of codepoints covered.
    pub fn char_count(&self) -> u64 {
        self.ranges
            .iter()
            .map(|&(lo, hi)| u64::from(hi - lo) + 1)
            .sum()
    }
}

/// Outcome of [`apply_missing_glyph_fallback`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackResult {
    /// Text with missing glyphs replaced/skipped, safe to paginate.
    pub text: String,
    /// Total missing-glyph occurrences (each replaced/skipped char).
    pub missing_count: usize,
    /// Distinct missing characters, sorted by codepoint. Its length is
    /// the missing-kind count; the list itself lets an import log show
    /// exactly which characters the font lacks.
    pub missing_chars: Vec<char>,
}

impl FallbackResult {
    /// Number of distinct missing characters.
    pub fn missing_kinds(&self) -> usize {
        self.missing_chars.len()
    }
}

/// The character a missing glyph becomes under `policy` for this set:
/// `□`, else `?`, else `None` (skip). Always `None` under
/// [`MissingGlyphPolicy::Skip`].
pub fn replacement_char(set: &GlyphSet, policy: MissingGlyphPolicy) -> Option<char> {
    match policy {
        MissingGlyphPolicy::Skip => None,
        MissingGlyphPolicy::Replace => {
            if set.contains(MISSING_GLYPH) {
                Some(MISSING_GLYPH)
            } else if set.contains(FALLBACK_GLYPH) {
                Some(FALLBACK_GLYPH)
            } else {
                None
            }
        }
    }
}

fn is_layout_whitespace(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\t' | ' ')
}

/// Replace/skip every character of `text` that `set` cannot draw,
/// counting occurrences and distinct kinds. See module docs for the
/// replacement chain and the whitespace exemption.
pub fn apply_missing_glyph_fallback(
    text: &str,
    set: &GlyphSet,
    policy: MissingGlyphPolicy,
) -> FallbackResult {
    let replacement = replacement_char(set, policy);
    let mut out = String::with_capacity(text.len());
    let mut missing_count = 0usize;
    let mut missing_chars: Vec<char> = Vec::new();
    for c in text.chars() {
        if is_layout_whitespace(c) || set.contains(c) {
            out.push(c);
        } else {
            missing_count += 1;
            if !missing_chars.contains(&c) {
                missing_chars.push(c);
            }
            if let Some(r) = replacement {
                out.push(r);
            }
        }
    }
    missing_chars.sort_unstable();
    FallbackResult {
        text: out,
        missing_count,
        missing_chars,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// ASCII printable + common CJK block + the box.
    fn typical_set() -> GlyphSet {
        GlyphSet::from_ranges(&[(' ', '~'), ('\u{4E00}', '\u{9FFF}'), ('□', '□')])
    }

    #[test]
    fn glyph_set_ranges_merge_and_search() {
        let mut set = GlyphSet::from_ranges(&[('e', 'g'), ('a', 'c'), ('x', 'x')]);
        assert!(set.contains('a') && set.contains('c'));
        assert!(!set.contains('d'));
        assert!(set.contains('e') && set.contains('g'));
        assert!(!set.contains('h'));
        // 'd' bridges the two ranges into one.
        set.insert('d');
        assert_eq!(set.range_count(), 2); // a..=g and x
        assert_eq!(set.char_count(), 7 + 1);
        // Reversed range is normalised, not a panic.
        let set = GlyphSet::from_ranges(&[('z', 'a')]);
        assert!(set.contains('m'));
        assert_eq!(set.char_count(), 26);
        // from_chars merges adjacents.
        let set = GlyphSet::from_chars(['中', '文', 'a', 'b', 'c', '中']);
        assert!(set.contains('中') && set.contains('文') && set.contains('b'));
        assert!(!set.contains('字'));
        assert_eq!(set.range_count(), 3);
        assert!(GlyphSet::new().is_empty());
        assert!(!GlyphSet::new().contains('a'));
    }

    #[test]
    fn replace_missing_with_box_and_count() {
        let set = typical_set();
        // 😀 and é are outside the set; 中文abc inside.
        let result =
            apply_missing_glyph_fallback("中文a😀béc😀", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "中文a□b□c□");
        assert_eq!(result.missing_count, 3);
        assert_eq!(result.missing_kinds(), 2);
        assert_eq!(result.missing_chars, vec!['é', '😀']); // sorted by codepoint
                                                           // Replacement preserves char count (offsets stay valid).
        assert_eq!(result.text.chars().count(), "中文a😀béc😀".chars().count());
    }

    #[test]
    fn skip_missing_and_count() {
        let set = typical_set();
        let result = apply_missing_glyph_fallback("中文a😀béc", &set, MissingGlyphPolicy::Skip);
        assert_eq!(result.text, "中文abc");
        assert_eq!(result.missing_count, 2);
        assert_eq!(result.missing_kinds(), 2);
    }

    #[test]
    fn box_missing_falls_back_to_question_mark() {
        // Font has ASCII (incl. '?') but no □.
        let set = GlyphSet::from_ranges(&[(' ', '~'), ('\u{4E00}', '\u{9FFF}')]);
        assert_eq!(
            replacement_char(&set, MissingGlyphPolicy::Replace),
            Some('?')
        );
        let result = apply_missing_glyph_fallback("中😀文", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "中?文");
        assert_eq!(result.missing_count, 1);
    }

    #[test]
    fn box_and_question_missing_skips() {
        // Font has only CJK: neither □ nor ? available.
        let set = GlyphSet::from_ranges(&[('\u{4E00}', '\u{9FFF}')]);
        assert_eq!(replacement_char(&set, MissingGlyphPolicy::Replace), None);
        let result = apply_missing_glyph_fallback("中a文😀", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "中文");
        assert_eq!(result.missing_count, 2);
        assert_eq!(result.missing_chars, vec!['a', '😀']);
    }

    #[test]
    fn literal_box_in_text_is_checked() {
        // □ in the source counts as missing when the font lacks it,
        // and passes through untouched when the font has it.
        let without = GlyphSet::from_ranges(&[(' ', '~')]);
        let result = apply_missing_glyph_fallback("a□b", &without, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "a?b");
        assert_eq!(result.missing_chars, vec!['□']);

        let with = typical_set();
        let result = apply_missing_glyph_fallback("a□b", &with, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "a□b");
        assert_eq!(result.missing_count, 0);
    }

    #[test]
    fn whitespace_controls_always_pass() {
        // Even an empty font keeps paragraph structure intact.
        let set = GlyphSet::new();
        let result =
            apply_missing_glyph_fallback("甲\n乙\r\n丙\t丁 戊", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "\n\r\n\t ");
        assert_eq!(result.missing_count, 5);
        assert_eq!(result.missing_kinds(), 5);
    }

    #[test]
    fn no_missing_and_empty_text() {
        let set = typical_set();
        let result = apply_missing_glyph_fallback(
            "第一章 开始\n正文abc。",
            &set,
            MissingGlyphPolicy::Replace,
        );
        // 。 is U+3002, outside the typical set ranges above.
        assert_eq!(result.missing_chars, vec!['。']);
        assert_eq!(result.text, "第一章 开始\n正文abc□");

        let result = apply_missing_glyph_fallback("", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "");
        assert_eq!(result.missing_count, 0);
        assert_eq!(result.missing_kinds(), 0);
    }

    #[test]
    fn fullwidth_forms_need_their_own_range() {
        // A font with CJK + ASCII but no fullwidth block: １２３ＡＢＣ
        // and ，。 are missing — the set definition must say so.
        let set = GlyphSet::from_ranges(&[(' ', '~'), ('\u{4E00}', '\u{9FFF}'), ('□', '□')]);
        let result =
            apply_missing_glyph_fallback("第１２３章，ＡＢＣ。", &set, MissingGlyphPolicy::Replace);
        assert_eq!(result.text, "第□□□章□□□□□");
        assert_eq!(result.missing_count, 8);
        assert_eq!(result.missing_kinds(), 8);
    }
}
