//! Chinese text pagination for a 16px font on a 320×480 panel.
//!
//! Scheme doc §5.2: at 16px the theoretical limit is 20 chars/line × 30
//! lines (zero margin, zero leading); the practical layout is about
//! 18–19 chars/line × 20–23 lines. [`LayoutConfig::default`] picks
//! 18 × 22, derived from 16px side margins and a 20px line height with
//! 20px top/bottom margins: `(320 − 2·16) / 16 = 18`,
//! `(480 − 2·20) / 20 = 22`.
//!
//! Width model: widths are counted in *half-width units*. A full-width
//! (CJK) character is 2 units, an ASCII character is 1 unit, so a line of
//! `chars_per_line` full-width characters holds `2 · chars_per_line`
//! units. This matches a fixed-pitch 16px CJK bitmap font with an 8px
//! half-width companion face.
//!
//! Line breaking is greedy, character by character (no word wrap for
//! Latin runs — acceptable for novel text, and it keeps offsets exact).
//! Kinsoku (标点避头尾) rules:
//!
//! - **No-start** characters (`，。、；：？！）】」』…` etc.) may not begin
//!   a line. Strategy: *hanging* (悬挂) — the character is appended to the
//!   current line even though it exceeds the nominal width, so the line
//!   may render one punctuation glyph into the margin. Consecutive
//!   no-start characters (e.g. `。」`) all hang.
//! - **No-end** characters (`（【「『…`) may not end a line. Strategy:
//!   *push-down* — trailing no-end characters are moved to the next line.
//!
//! Paragraphs (separated by `\n`; `\r\n` tolerated) get a first-line
//! indent of [`LayoutConfig::indent_chars`] full-width spaces (default
//! two, the Chinese typesetting convention). Leading/trailing whitespace
//! of the source paragraph is stripped before indenting, so pre-indented
//! TXT does not double-indent. An empty paragraph becomes one blank line.
//!
//! Every [`Line`] carries the char/byte offset of its first source
//! character, which is what bookmarks store (see [`crate::bookmark`]).

use alloc::{string::String, vec::Vec};

/// Layout parameters. All fields are public so the firmware settings page
/// can tweak them; use [`LayoutConfig::from_screen`] to derive the
/// character grid from pixel geometry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LayoutConfig {
    /// Full-width characters per line (default 18).
    pub chars_per_line: u16,
    /// Lines per page (default 22).
    pub lines_per_page: u16,
    /// First-line indent, in full-width characters (default 2).
    pub indent_chars: u8,
    /// Font size in pixels (default 16). Informational for the renderer;
    /// pagination itself works in character units.
    pub font_px: u16,
    /// Line height in pixels, font + leading (default 20).
    pub line_height_px: u16,
    /// Left/right margin in pixels (default 16).
    pub margin_x_px: u16,
    /// Top/bottom margin in pixels (default 20).
    pub margin_y_px: u16,
}

impl Default for LayoutConfig {
    fn default() -> Self {
        Self {
            chars_per_line: 18,
            lines_per_page: 22,
            indent_chars: 2,
            font_px: 16,
            line_height_px: 20,
            margin_x_px: 16,
            margin_y_px: 20,
        }
    }
}

impl LayoutConfig {
    /// Derive the character grid from screen geometry. The full-width
    /// glyph is assumed square (`font_px` wide). Results are clamped to
    /// at least 1×1 so degenerate settings cannot divide by zero or loop.
    pub fn from_screen(
        width_px: u16,
        height_px: u16,
        font_px: u16,
        margin_x_px: u16,
        margin_y_px: u16,
        line_height_px: u16,
    ) -> Self {
        let font = font_px.max(1);
        let line_height = line_height_px.max(1);
        let usable_w = width_px.saturating_sub(margin_x_px.saturating_mul(2));
        let usable_h = height_px.saturating_sub(margin_y_px.saturating_mul(2));
        Self {
            chars_per_line: (usable_w / font).max(1),
            lines_per_page: (usable_h / line_height).max(1),
            indent_chars: 2,
            font_px,
            line_height_px,
            margin_x_px,
            margin_y_px,
        }
    }

    /// Line capacity in half-width units.
    pub fn capacity_half(&self) -> u32 {
        u32::from(self.chars_per_line.max(1)) * 2
    }

    /// Clamp fields into a usable range (indent must leave room for text).
    fn normalized(&self) -> Self {
        let mut cfg = *self;
        cfg.chars_per_line = cfg.chars_per_line.max(1);
        cfg.lines_per_page = cfg.lines_per_page.max(1);
        let max_indent = cfg.chars_per_line.saturating_sub(1).min(u16::from(u8::MAX)) as u8;
        cfg.indent_chars = cfg.indent_chars.min(max_indent);
        cfg
    }
}

/// One typeset line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    /// Display text, including the first-line indent (full-width spaces)
    /// when [`Line::indent`] is set. Blank lines have empty text.
    pub text: String,
    /// Char offset (in `char`s, not bytes) of the first source character
    /// on this line. For a blank line, the offset of the empty paragraph.
    pub char_offset: usize,
    /// Byte offset of the first source character on this line.
    pub byte_offset: usize,
    /// True for the first line of a paragraph (text starts with indent).
    pub indent: bool,
    /// True for a blank line produced by an empty paragraph.
    pub blank: bool,
}

/// One page of lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    /// Zero-based page index within the paginated text.
    pub index: usize,
    pub lines: Vec<Line>,
    /// Char offset of the first line (0 for an empty page).
    pub char_offset: usize,
}

/// Width of a character in half-width units: 2 for full-width (CJK,
/// full-width punctuation/forms), 1 otherwise (ASCII, half-width kana,
/// most other scripts). Control characters are 0.
///
/// The wide ranges below are the usual East Asian Wide/Fullwidth blocks,
/// written out by hand to keep the crate dependency-free; this is a
/// pragmatic subset, not a full UAX #11 implementation.
pub fn char_width(c: char) -> u8 {
    let cp = c as u32;
    if cp < 0x20 {
        return 0;
    }
    let wide = matches!(cp,
        0x1100..=0x115F      // Hangul Jamo
        | 0x2E80..=0xA4CF    // CJK radicals … Yi
        | 0xAC00..=0xD7A3    // Hangul syllables
        | 0xF900..=0xFAFF    // CJK compatibility ideographs
        | 0xFE30..=0xFE6F    // CJK compatibility forms / small forms
        | 0xFF00..=0xFF60    // Fullwidth forms
        | 0xFFE0..=0xFFE6    // Fullwidth signs
        | 0x20000..=0x2FFFD  // CJK ext. B and beyond
        | 0x30000..=0x3FFFD
    );
    if wide {
        2
    } else {
        1
    }
}

/// Characters that must not start a line (行首禁则).
pub fn is_no_start(c: char) -> bool {
    matches!(
        c,
        '，' | '。'
            | '、'
            | '；'
            | '：'
            | '？'
            | '！'
            | '）'
            | '】'
            | '」'
            | '』'
            | '〉'
            | '》'
            | '…'
            | '—'
            | '·'
            | '％'
            | '﹐'
            | '﹑'
            | '﹒'
            | '﹔'
            | '﹕'
            | '﹖'
            | '﹗'
            | '﹚'
            | '﹜'
            | '｡'
            | '､'
            | '｣'
            | '･'
            | ','
            | '.'
            | ';'
            | ':'
            | '?'
            | '!'
            | ')'
            | ']'
            | '}'
            | '%'
    )
}

/// Characters that must not end a line (行尾禁则).
pub fn is_no_end(c: char) -> bool {
    matches!(
        c,
        '（' | '【' | '「' | '『' | '〈' | '《' | '﹙' | '﹛' | '｢' | '(' | '[' | '{'
    )
}

#[derive(Debug, Clone, Copy)]
struct Item {
    ch: char,
    char_offset: usize,
    byte_offset: usize,
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\u{3000}' | '\r')
}

/// Paginate `text` (UTF-8; GBK transcoding is the caller's job) according
/// to `config`. Always returns at least one page; empty text yields one
/// page with no lines.
pub fn paginate(text: &str, config: &LayoutConfig) -> Vec<Page> {
    let cfg = config.normalized();
    let lines = typeset_lines(text, &cfg);
    let per_page = cfg.lines_per_page as usize;
    let mut pages = Vec::new();
    if lines.is_empty() {
        pages.push(Page {
            index: 0,
            lines: Vec::new(),
            char_offset: 0,
        });
        return pages;
    }
    let mut iter = lines.into_iter().peekable();
    let mut index = 0;
    while iter.peek().is_some() {
        let page_lines: Vec<Line> = iter.by_ref().take(per_page).collect();
        let char_offset = page_lines.first().map_or(0, |l| l.char_offset);
        pages.push(Page {
            index,
            lines: page_lines,
            char_offset,
        });
        index += 1;
    }
    pages
}

/// Index of the page containing `char_offset` (the last page whose start
/// is at or before the offset; offsets past the end clamp to the last
/// page). Used to resume from a bookmark after re-pagination.
pub fn find_page(pages: &[Page], char_offset: usize) -> Option<usize> {
    if pages.is_empty() {
        return None;
    }
    // 页起始偏移单调不减，二分查找（与原线性扫描结果严格一致，
    // 含相同偏移时取最后一页：partition_point 给出 <= 的个数）。
    let n = pages.partition_point(|page| page.char_offset <= char_offset);
    Some(n.saturating_sub(1))
}

fn typeset_lines(text: &str, cfg: &LayoutConfig) -> Vec<Line> {
    // 逐段流式排版：只保留当前段的 Item 缓冲并复用其容量，
    // 不再先把全文拆成 Vec<Vec<Item>>（省一轮分配与驻留内存）。
    // 段落切分/偏移语义与原实现逐字一致（回归测试覆盖）。
    let mut lines = Vec::new();
    let mut current: Vec<Item> = Vec::new();
    // Line-building buffers reused across paragraphs and line breaks
    // (see wrap_paragraph): capacities survive, so a chapter does
    // not regrow `cur` from empty on every line.
    let mut cur: Vec<Item> = Vec::new();
    let mut carried: Vec<Item> = Vec::new();
    let mut para_start = (0usize, 0usize);
    let mut ended_with_newline = false;
    for (char_idx, (byte_idx, ch)) in text.char_indices().enumerate() {
        if ch == '\n' {
            wrap_paragraph(
                &current,
                para_start.0,
                para_start.1,
                cfg,
                &mut lines,
                &mut cur,
                &mut carried,
            );
            current.clear();
            para_start = (char_idx + 1, byte_idx + 1);
            ended_with_newline = true;
        } else {
            current.push(Item {
                ch,
                char_offset: char_idx,
                byte_offset: byte_idx,
            });
            ended_with_newline = false;
        }
    }
    if !ended_with_newline && !text.is_empty() {
        wrap_paragraph(
            &current,
            para_start.0,
            para_start.1,
            cfg,
            &mut lines,
            &mut cur,
            &mut carried,
        );
    }
    lines
}

fn wrap_paragraph(
    items: &[Item],
    start_char: usize,
    start_byte: usize,
    cfg: &LayoutConfig,
    out: &mut Vec<Line>,
    cur: &mut Vec<Item>,
    carried: &mut Vec<Item>,
) {
    // Strip source leading/trailing whitespace; we add our own indent.
    let mut slice = items;
    while let Some((first, rest)) = slice.split_first() {
        if is_space(first.ch) {
            slice = rest;
        } else {
            break;
        }
    }
    while let Some((last, rest)) = slice.split_last() {
        if is_space(last.ch) {
            slice = rest;
        } else {
            break;
        }
    }
    if slice.is_empty() {
        out.push(Line {
            text: String::new(),
            char_offset: start_char,
            byte_offset: start_byte,
            indent: false,
            blank: true,
        });
        return;
    }

    let capacity = cfg.capacity_half();
    let indent_half = u32::from(cfg.indent_chars) * 2;
    let mut first_line = true;
    // `cur`/`carried` arrive empty with reusable capacity and leave
    // empty. Previously every line break replaced `cur` with the
    // freshly allocated `carried`, discarding cur's capacity, so
    // each line regrew from zero (~5 reallocations × ~180 lines per
    // chapter). Now the two buffers swap: emit_line clears `cur`
    // (capacity kept), then swap puts the carried items in `cur`
    // and the empty capacity in `carried` for the next break.
    debug_assert!(cur.is_empty() && carried.is_empty());
    let mut cur_width: u32 = 0;

    for &item in slice {
        let ch = item.ch;
        if is_space(ch) {
            // Internal space: keep one half-width space, never at line
            // start, and break instead of overflowing.
            if cur.is_empty() {
                continue;
            }
            if cur_width + 1 > line_capacity(capacity, indent_half, first_line) {
                split_trailing_no_end(cur, carried);
                emit_line(out, cur, first_line, cfg);
                first_line = false;
                cur_width = width_of(carried);
                core::mem::swap(cur, carried);
                continue;
            }
            cur.push(Item { ch: ' ', ..item });
            cur_width += 1;
            continue;
        }

        let w = u32::from(char_width(ch).max(1));
        let cap = line_capacity(capacity, indent_half, first_line);
        if cur.is_empty() || cur_width + w <= cap {
            cur.push(item);
            cur_width += w;
        } else if is_no_start(ch) {
            // Hanging: punctuation stays on this line past nominal width.
            // Further no-start chars hang too; the next normal char will
            // trigger the break below.
            cur.push(item);
            cur_width += w;
        } else {
            // Break before `ch`, pushing trailing no-end chars down.
            split_trailing_no_end(cur, carried);
            emit_line(out, cur, first_line, cfg);
            first_line = false;
            core::mem::swap(cur, carried);
            cur_width = width_of(cur);
            cur.push(item);
            cur_width += w;
        }
    }
    if !cur.is_empty() {
        emit_line(out, cur, first_line, cfg);
    }
    debug_assert!(cur.is_empty() && carried.is_empty());
}

fn line_capacity(capacity: u32, indent_half: u32, first_line: bool) -> u32 {
    if first_line {
        capacity.saturating_sub(indent_half).max(2)
    } else {
        capacity
    }
}

fn width_of(items: &[Item]) -> u32 {
    items
        .iter()
        .map(|i| u32::from(char_width(i.ch).max(1)))
        .sum()
}

/// Move trailing no-end items (keeping at least one item on the
/// line) into `carried` in order, to start the next line. `carried`
/// must arrive empty; its capacity is reused across breaks.
fn split_trailing_no_end(cur: &mut Vec<Item>, carried: &mut Vec<Item>) {
    debug_assert!(carried.is_empty());
    while cur.len() > 1 {
        match cur.last() {
            Some(last) if is_no_end(last.ch) => {
                carried.push(cur.pop().expect("len checked"));
            }
            _ => break,
        }
    }
    carried.reverse();
}

fn emit_line(out: &mut Vec<Line>, cur: &mut Vec<Item>, indent: bool, cfg: &LayoutConfig) {
    // Trim trailing spaces for display.
    while matches!(cur.last(), Some(last) if last.ch == ' ') {
        cur.pop();
    }
    if cur.is_empty() {
        return;
    }
    // 预留容量避免逐字 push 反复扩容（内容不变）。
    let cap: usize =
        cur.iter().map(|i| i.ch.len_utf8()).sum::<usize>() + usize::from(cfg.indent_chars) * 3;
    let mut text = String::with_capacity(cap);
    if indent {
        for _ in 0..cfg.indent_chars {
            text.push('\u{3000}');
        }
    }
    for item in cur.iter() {
        text.push(item.ch);
    }
    out.push(Line {
        text,
        char_offset: cur[0].char_offset,
        byte_offset: cur[0].byte_offset,
        indent,
        blank: false,
    });
    cur.clear();
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{format, vec};

    fn cfg(chars: u16, lines: u16) -> LayoutConfig {
        LayoutConfig {
            chars_per_line: chars,
            lines_per_page: lines,
            ..LayoutConfig::default()
        }
    }

    fn all_lines(pages: &[Page]) -> Vec<&Line> {
        pages.iter().flat_map(|p| p.lines.iter()).collect()
    }

    #[test]
    fn default_layout_matches_scheme() {
        let c = LayoutConfig::default();
        assert_eq!(c.chars_per_line, 18);
        assert_eq!(c.lines_per_page, 22);
        assert_eq!(c.font_px, 16);
        // 320x480, 16px font, 16px side margins, 20px top/bottom, 20px leading.
        assert_eq!(LayoutConfig::from_screen(320, 480, 16, 16, 20, 20), c);
        // 8px side margins -> 19 chars/line (the other end of 18~19).
        assert_eq!(
            LayoutConfig::from_screen(320, 480, 16, 8, 20, 20).chars_per_line,
            19
        );
    }

    #[test]
    fn widths_full_and_half() {
        assert_eq!(char_width('中'), 2);
        assert_eq!(char_width('，'), 2);
        assert_eq!(char_width('a'), 1);
        assert_eq!(char_width('1'), 1);
        assert_eq!(char_width(' '), 1);
        assert_eq!(char_width('ｱ'), 1); // half-width kana
    }

    #[test]
    fn long_paragraph_wraps_with_indent() {
        // 10 chars/line, indent 2 -> first line 8 chars, then 10 each.
        let text: String = "字".repeat(28);
        let pages = paginate(&text, &cfg(10, 100));
        let lines = all_lines(&pages);
        assert_eq!(lines.len(), 3);
        assert!(lines[0].indent);
        assert_eq!(lines[0].text.chars().count(), 2 + 8);
        assert!(lines[0].text.starts_with("\u{3000}\u{3000}"));
        assert_eq!(lines[1].text.chars().count(), 10);
        assert_eq!(lines[2].text.chars().count(), 10);
        assert_eq!(lines[0].char_offset, 0);
        assert_eq!(lines[1].char_offset, 8);
        assert_eq!(lines[2].char_offset, 18);
        assert_eq!(lines[1].byte_offset, 8 * 3);
    }

    #[test]
    fn source_indent_not_doubled() {
        let pages = paginate("\u{3000}\u{3000}正文开始", &cfg(10, 10));
        let lines = all_lines(&pages);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].text, "\u{3000}\u{3000}正文开始");
        assert_eq!(lines[0].char_offset, 2);
    }

    #[test]
    fn blank_lines_preserved() {
        let pages = paginate("第一段。\n\n第二段。\n", &cfg(10, 10));
        let lines = all_lines(&pages);
        assert_eq!(lines.len(), 3);
        assert!(!lines[0].blank);
        assert!(lines[1].blank);
        assert_eq!(lines[1].text, "");
        assert!(!lines[2].blank);
        assert!(lines[2].indent);
        // Offsets: "第一段。\n" = 5 chars, blank para at 5, "\n" then 第二段 at 6.
        assert_eq!(lines[1].char_offset, 5);
        assert_eq!(lines[2].char_offset, 6);
    }

    #[test]
    fn empty_text_one_empty_page() {
        let pages = paginate("", &LayoutConfig::default());
        assert_eq!(pages.len(), 1);
        assert!(pages[0].lines.is_empty());
    }

    #[test]
    fn no_start_punctuation_hangs() {
        // 5 chars/line, indent 0 for clarity: "一二三四五" fills line 1,
        // "。" must not start line 2, so it hangs on line 1.
        let mut c = cfg(5, 10);
        c.indent_chars = 0;
        let pages = paginate("一二三四五。六七", &c);
        let lines = all_lines(&pages);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "一二三四五。");
        assert_eq!(lines[1].text, "六七");
        assert_eq!(lines[1].char_offset, 6);
    }

    #[test]
    fn consecutive_no_start_all_hang() {
        let mut c = cfg(5, 10);
        c.indent_chars = 0;
        let pages = paginate("他说道好。」然后", &c);
        let lines = all_lines(&pages);
        assert_eq!(lines[0].text, "他说道好。」");
        assert_eq!(lines[1].text, "然后");
    }

    #[test]
    fn no_end_punctuation_pushed_down() {
        // "一二三四「" would fill line 1 ending with 「; the bracket is
        // pushed to line 2 instead.
        let mut c = cfg(5, 10);
        c.indent_chars = 0;
        let pages = paginate("一二三四「五六」", &c);
        let lines = all_lines(&pages);
        assert_eq!(lines[0].text, "一二三四");
        assert_eq!(lines[1].text, "「五六」");
        assert_eq!(lines[1].char_offset, 4);
    }

    #[test]
    fn no_line_starts_or_ends_with_forbidden() {
        // Property-style check over a punctuation-rich paragraph at the
        // real default layout.
        let text = "他说：「你好，世界！」然后（小声地）笑了笑，问道：真的吗？是的；没错、就是这样。她点了点头……【注】这是一个测试，用来验证避头尾规则在默认版式下成立。";
        let pages = paginate(text, &LayoutConfig::default());
        for line in all_lines(&pages) {
            let body: String = line
                .text
                .chars()
                .skip(if line.indent { 2 } else { 0 })
                .collect();
            if let Some(first) = body.chars().next() {
                assert!(!is_no_start(first), "line starts with {first}: {body}");
            }
            if let Some(last) = body.chars().last() {
                assert!(!is_no_end(last), "line ends with {last}: {body}");
            }
        }
    }

    #[test]
    fn half_width_mixed() {
        // 5 full-width = 10 half units. "中文abc中文" = 2+2+1+1+1+2+2 = 11,
        // so the last 文 wraps.
        let mut c = cfg(5, 10);
        c.indent_chars = 0;
        let pages = paginate("中文abc中文x", &c);
        let lines = all_lines(&pages);
        assert_eq!(lines[0].text, "中文abc中");
        assert_eq!(lines[1].text, "文x");
        assert_eq!(lines[1].char_offset, 6);
    }

    #[test]
    fn pagination_splits_pages() {
        // 4 chars/line, 2 lines/page; each paragraph below is 1 line.
        let text = "一\n二\n三\n四\n五";
        let pages = paginate(text, &cfg(4, 2));
        assert_eq!(pages.len(), 3);
        assert_eq!(pages[0].lines.len(), 2);
        assert_eq!(pages[1].lines.len(), 2);
        assert_eq!(pages[2].lines.len(), 1);
        assert_eq!(pages[1].index, 1);
        assert_eq!(pages[2].char_offset, 8);
        assert_eq!(find_page(&pages, 0), Some(0));
        assert_eq!(find_page(&pages, 3), Some(0));
        assert_eq!(find_page(&pages, 4), Some(1));
        assert_eq!(find_page(&pages, 9999), Some(2));
    }

    #[test]
    fn paginate_snapshot_hash_unchanged() {
        // Same deterministic corpus as tools/perf-bench; hash taken
        // before the cur/carried buffer-reuse rewrite. Any line
        // text/offset drift changes it.
        let para = "他说：「第3章的答案是42！」然后笑了笑（小声地），问道：真的吗？\
            她点了点头……窗外雨声渐密，Chapter 12 的标题在灯下泛着微光。\
            价格是3.14元，折扣50%！这怎么可能？（是的）——他又点了点头，\
            把书翻到下一页，继续读下去，仿佛整个世界都安静了下来。";
        let mut text = String::from("第一章 雨夜\n");
        for _ in 0..18 {
            text.push_str(para);
            text.push('\n');
        }
        let pages = paginate(&text, &LayoutConfig::default());
        assert_eq!(pages.len(), 6);
        assert_eq!(pages.iter().map(|p| p.lines.len()).sum::<usize>(), 127);
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for page in &pages {
            for line in &page.lines {
                for b in line.text.bytes() {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3);
                }
                hash = (hash ^ line.char_offset as u64).wrapping_mul(0x0000_0100_0000_01b3);
                hash = (hash ^ line.byte_offset as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
        assert_eq!(hash, 0x1c5e_8626_5e6e_7881);
    }

    #[test]
    fn find_page_duplicate_offsets_takes_last() {
        // 二分实现与原线性扫描一致：相同起始偏移取最后一页。
        let mk = |index, char_offset| Page {
            index,
            lines: Vec::new(),
            char_offset,
        };
        let pages = vec![mk(0, 0), mk(1, 10), mk(2, 10), mk(3, 20)];
        assert_eq!(find_page(&pages, 0), Some(0));
        assert_eq!(find_page(&pages, 9), Some(0));
        assert_eq!(find_page(&pages, 10), Some(2));
        assert_eq!(find_page(&pages, 999), Some(3));
        assert_eq!(find_page(&[], 0), None);
    }

    #[test]
    fn crlf_tolerated() {
        let pages = paginate("甲\r\n乙", &cfg(10, 10));
        let lines = all_lines(&pages);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "\u{3000}\u{3000}甲");
        assert_eq!(lines[1].char_offset, 3);
    }

    #[test]
    fn offsets_reconstruct_source() {
        // Concatenating line bodies (minus indent) reproduces the source
        // paragraph exactly: no char lost or duplicated by kinsoku moves.
        let text = "「开始了。」他说（小声）。然后……继续，继续；继续：继续？继续！";
        let mut c = cfg(6, 10);
        c.indent_chars = 0;
        let pages = paginate(text, &c);
        let joined: String = all_lines(&pages).iter().map(|l| l.text.as_str()).collect();
        assert_eq!(joined, text);
        // Each line's char_offset points at its first char in the source.
        let src: Vec<char> = text.chars().collect();
        for line in all_lines(&pages) {
            assert_eq!(src[line.char_offset], line.text.chars().next().unwrap());
        }
        let _ = format!("{pages:?}"); // Debug derives work under no_std
        let _ = vec![1, 2, 3];
    }

    fn no_indent_cfg(chars: u16) -> LayoutConfig {
        let mut c = cfg(chars, 100);
        c.indent_chars = 0;
        c
    }

    fn line_texts(pages: &[Page]) -> Vec<&str> {
        all_lines(pages).iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn fullwidth_digits_and_letters_are_wide() {
        for c in ['０', '５', '９', 'Ａ', 'Ｚ', 'ａ', 'ｚ', '！', '？', '：'] {
            assert_eq!(char_width(c), 2, "{c}");
        }
        for c in [
            '0', '5', '9', 'A', 'Z', 'a', 'z', '!', '?', ':', ',', '.', '(', ')',
        ] {
            assert_eq!(char_width(c), 1, "{c}");
        }
        // Fullwidth chapter number wraps like CJK: 5 wide chars/line.
        let pages = paginate("第１２３４５６章", &no_indent_cfg(5));
        assert_eq!(line_texts(&pages), vec!["第１２３４", "５６章"]);
    }

    #[test]
    fn halfwidth_punctuation_hangs_and_pushes() {
        // 3 wide = 6 half units: "abcdef" fills the line, "," hangs.
        let pages = paginate("abcdef,ghi", &no_indent_cfg(3));
        assert_eq!(line_texts(&pages), vec!["abcdef,", "ghi"]);
        // Half-width opening bracket must not end a line: pushed down.
        let pages = paginate("abcde(fg", &no_indent_cfg(3));
        assert_eq!(line_texts(&pages), vec!["abcde", "(fg"]);
        // Half-width kana punctuation follows the same rules.
        assert!(is_no_start('｡') && is_no_start('､') && is_no_start('｣'));
        assert!(is_no_end('｢'));
        let pages = paginate("ｱｲｳｴｵｶ｡ｷ", &no_indent_cfg(3));
        assert_eq!(line_texts(&pages), vec!["ｱｲｳｴｵｶ｡", "ｷ"]);
    }

    #[test]
    fn long_consecutive_no_start_chain_all_hangs() {
        // Five full-width chars fill the line; the whole punctuation
        // run hangs instead of starting the next line.
        let pages = paginate("一二三四五，。！？；六", &no_indent_cfg(5));
        assert_eq!(line_texts(&pages), vec!["一二三四五，。！？；", "六"]);
        // Mixed full/half-width closers hang together too.
        let pages = paginate("一二三四五。!?)六", &no_indent_cfg(5));
        assert_eq!(line_texts(&pages), vec!["一二三四五。!?)", "六"]);
    }

    #[test]
    fn consecutive_no_end_brackets_all_push_down() {
        // "一二三「「" exactly fills the line but ends with open
        // brackets; both are pushed to the next line.
        let pages = paginate("一二三「「四五", &no_indent_cfg(5));
        assert_eq!(line_texts(&pages), vec!["一二三", "「「四五"]);
    }

    #[test]
    fn chapter_title_mixed_widths_paginates_cleanly() {
        // TOC / title scenario: full-width digits, ASCII, brackets.
        let title = "第１２３章 ABC：决战（上）Chapter 123!";
        for chars in 4..=18 {
            let pages = paginate(title, &no_indent_cfg(chars));
            for line in all_lines(&pages) {
                assert!(!line.text.is_empty());
                let first = line.text.chars().next().unwrap();
                let last = line.text.chars().last().unwrap();
                assert!(!is_no_start(first), "width {chars}: {line:?}");
                assert!(!is_no_end(last), "width {chars}: {line:?}");
            }
        }
        // Exact break at a narrow width (8 wide = 16 half units):
        // 第１２３章(10) + space(1) + ABC(3) + ：(2) = 16 fills line 1.
        let pages = paginate(title, &no_indent_cfg(8));
        assert_eq!(line_texts(&pages)[0], "第１２３章 ABC：");
    }

    #[test]
    fn punctuation_only_paragraphs_do_not_crash() {
        for text in [
            "，。！？；：",
            "（（（",
            "）））",
            "...???!!!",
            "「」『』",
            "……——",
        ] {
            for chars in 1..=6 {
                let pages = paginate(text, &no_indent_cfg(chars));
                let joined: String = line_texts(&pages).concat();
                assert_eq!(joined, text, "width {chars}");
                assert!(all_lines(&pages).iter().all(|l| !l.text.is_empty()));
            }
        }
    }

    #[test]
    fn kinsoku_holds_across_widths_and_mixed_text() {
        // Property sweep: full/half-width mix, digits, brackets and
        // consecutive punctuation; no line may start/end forbidden,
        // and no character may be lost or duplicated.
        let texts = [
            "他说：「第3章的答案是42！」然后笑了（小声地），问道：真的吗？！是的……",
            "Chapter12：ＡＢＣ与123混排，标点，。！？连续出现；还有（括号）【注】。",
            "价格是3.14元，折扣50%！真的吗？（是的）——他点了点头。",
        ];
        for text in texts {
            for chars in 3..=18 {
                let pages = paginate(text, &no_indent_cfg(chars));
                let joined: String = line_texts(&pages).concat();
                assert_eq!(joined, text, "width {chars}");
                for line in all_lines(&pages) {
                    let first = line.text.chars().next().unwrap();
                    let last = line.text.chars().last().unwrap();
                    assert!(!is_no_start(first), "width {chars}: {:?}", line.text);
                    assert!(!is_no_end(last), "width {chars}: {:?}", line.text);
                }
            }
        }
    }
}
