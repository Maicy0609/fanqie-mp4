//! TXT parsing and chapter detection.
//!
//! Input is `&str` (UTF-8). GBK/GB18030 transcoding is the caller's job
//! (firmware import path or the sync service): this crate never guesses an
//! encoding, so offsets always refer to the exact string handed in.
//!
//! Chapter titles are recognised line by line with hand-written matching
//! (no `regex` crate, keeping the crate `no_std` and dependency-free).
//! Recognised forms, after trimming leading/trailing whitespace
//! (including full-width spaces):
//!
//! - `第X章 / 节 / 回 / 卷 / 集 / 部 / 篇` where X is Arabic digits,
//!   full-width digits, or Chinese numerals (`第一百二十三章`), with an
//!   optional title after it (`第一章 初入江湖`, `第3章：风起`).
//! - `卷X`, `上卷 / 中卷 / 下卷`.
//! - `Chapter N` / `CHAPTER N` (Arabic or Roman numerals).
//! - Special titles: `序章 楔子 序言 前言 引子 终章 尾声 后记 番外
//!   番外篇 完本感言` (exact, or followed by a separator/title;
//!   `番外一`, `番外1` also match).
//!
//! False-positive guards: a candidate line longer than
//! [`MAX_TITLE_CHARS`] chars, or containing sentence punctuation
//! (`。；！？`), is body text, not a title; `第一章的内容…` (unit followed
//! by `的/是/里/中`) is likewise rejected.
//!
//! If no chapter is found the whole book is one chapter titled `全文`.
//! Non-whitespace content before the first chapter becomes a `卷首`
//! chapter so no text is unreachable from the table of contents.

use alloc::{string::String, vec::Vec};

/// Maximum length of a chapter-title line, in chars.
pub const MAX_TITLE_CHARS: usize = 60;

/// One chapter: title plus where it starts in the source text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Chapter {
    /// Trimmed title line as it appears in the source.
    pub title: String,
    /// Char offset of the title's first character.
    pub char_offset: usize,
    /// Byte offset of the title's first character.
    pub byte_offset: usize,
}

/// A parsed book: chapter table plus total size. The text itself is not
/// owned here; slice it with the chapter offsets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Book {
    pub chapters: Vec<Chapter>,
    pub total_chars: usize,
    pub total_bytes: usize,
}

impl Book {
    /// Index of the chapter containing `char_offset` (last chapter whose
    /// start is at or before the offset).
    pub fn chapter_index_at(&self, char_offset: usize) -> Option<usize> {
        if self.chapters.is_empty() {
            return None;
        }
        let mut found = 0;
        for (i, ch) in self.chapters.iter().enumerate() {
            if ch.char_offset <= char_offset {
                found = i;
            } else {
                break;
            }
        }
        Some(found)
    }

    /// The chapter containing `char_offset`.
    pub fn chapter_at(&self, char_offset: usize) -> Option<&Chapter> {
        self.chapter_index_at(char_offset)
            .map(|i| &self.chapters[i])
    }
}

/// Parse `text` into a [`Book`] chapter table.
pub fn parse_book(text: &str) -> Book {
    let mut chapters: Vec<Chapter> = Vec::new();
    let mut first_content: Option<(usize, usize)> = None; // (char, byte)

    let mut char_idx = 0usize;
    for line in text.split('\n') {
        let line_byte_start = byte_offset_of(text, line);
        let trimmed = trim_line(line);
        if !trimmed.is_empty() {
            let lead_bytes = line.len() - line.trim_start_matches(is_trim_char).len();
            let lead_chars = line[..lead_bytes].chars().count();
            if first_content.is_none() {
                first_content = Some((char_idx + lead_chars, line_byte_start + lead_bytes));
            }
            if is_chapter_title(trimmed) {
                chapters.push(Chapter {
                    title: String::from(trimmed),
                    char_offset: char_idx + lead_chars,
                    byte_offset: line_byte_start + lead_bytes,
                });
            }
        }
        char_idx += line.chars().count() + 1; // + '\n'
    }

    let total_chars = text.chars().count();
    if chapters.is_empty() {
        chapters.push(Chapter {
            title: String::from("全文"),
            char_offset: 0,
            byte_offset: 0,
        });
    } else if let Some((fc, fb)) = first_content {
        if fc < chapters[0].char_offset {
            chapters.insert(
                0,
                Chapter {
                    title: String::from("卷首"),
                    char_offset: fc,
                    byte_offset: fb,
                },
            );
        }
    }

    Book {
        chapters,
        total_chars,
        total_bytes: text.len(),
    }
}

/// Byte offset of a `split('\n')` slice within its parent string.
fn byte_offset_of(parent: &str, slice: &str) -> usize {
    slice.as_ptr() as usize - parent.as_ptr() as usize
}

fn is_trim_char(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\u{3000}' | '\u{FEFF}')
}

fn trim_line(line: &str) -> &str {
    line.trim_matches(is_trim_char)
}

/// Is this (already trimmed) line a chapter title?
pub fn is_chapter_title(line: &str) -> bool {
    let n = line.chars().count();
    if n == 0 || n > MAX_TITLE_CHARS {
        return false;
    }
    if line.chars().any(|c| matches!(c, '。' | '；' | '！' | '？')) {
        return false;
    }
    is_numbered_title(line)
        || is_volume_title(line)
        || is_chapter_en_title(line)
        || is_special_title(line)
}

fn is_numeral_char(c: char) -> bool {
    matches!(
        c,
        '0'..='9'
            | '０'..='９'
            | '零' | '〇' | '一' | '二' | '三' | '四' | '五' | '六' | '七' | '八' | '九'
            | '十' | '百' | '千' | '万' | '两' | '廿' | '卅'
    )
}

/// `第X章…` and friends.
fn is_numbered_title(line: &str) -> bool {
    let mut chars = line.chars();
    if chars.next() != Some('第') {
        return false;
    }
    let mut saw_numeral = false;
    let mut unit = None;
    for c in chars.by_ref() {
        if is_numeral_char(c) {
            saw_numeral = true;
        } else {
            unit = Some(c);
            break;
        }
    }
    if !saw_numeral {
        return false;
    }
    match unit {
        Some('章' | '节' | '回' | '卷' | '集' | '部' | '篇') => {}
        _ => return false,
    }
    // Reject body sentences like "第一章的内容是…" / "第三章里写道…".
    !matches!(chars.next(), Some('的' | '是' | '里' | '中'))
}

/// `卷X`, `上卷` etc. (`第X卷` is covered by [`is_numbered_title`]).
fn is_volume_title(line: &str) -> bool {
    let mut chars = line.chars();
    match chars.next() {
        Some('卷') => {
            // 卷 + numeral, then end / separator / title.
            matches!(chars.next(), Some(c) if is_numeral_char(c))
        }
        Some('上' | '中' | '下') => {
            if chars.next() != Some('卷') {
                return false;
            }
            match chars.next() {
                None => true,
                Some(c) => is_separator(c),
            }
        }
        _ => false,
    }
}

/// `Chapter 12`, `CHAPTER IV: …` (ASCII case-insensitive).
fn is_chapter_en_title(line: &str) -> bool {
    let bytes = line.as_bytes();
    if bytes.len() < 8 {
        return false;
    }
    if !bytes[..7].eq_ignore_ascii_case(b"chapter") {
        return false;
    }
    let rest = &line[7..];
    let rest = rest.trim_start_matches([' ', '\t']);
    // Arabic digits…
    if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        return true;
    }
    // …or a Roman numeral followed by end/separator.
    let roman_len = rest
        .chars()
        .take_while(|c| matches!(c, 'I' | 'V' | 'X' | 'L' | 'C' | 'D' | 'M'))
        .count();
    if roman_len == 0 {
        return false;
    }
    match rest.chars().nth(roman_len) {
        None => true,
        Some(c) => is_separator(c) || c == ' ',
    }
}

const SPECIAL_TITLES: &[&str] = &[
    "番外篇",
    "完本感言",
    "序章",
    "楔子",
    "序言",
    "前言",
    "引子",
    "终章",
    "尾声",
    "后记",
    "番外",
];

fn is_special_title(line: &str) -> bool {
    for special in SPECIAL_TITLES {
        if let Some(rest) = line.strip_prefix(special) {
            if rest.is_empty() {
                return true;
            }
            let first = rest.chars().next().expect("rest non-empty");
            if is_separator(first) || first == ' ' || first == '\u{3000}' {
                return true;
            }
            // 番外一 / 番外1 / 终章2 style numbering.
            if (*special == "番外" || *special == "番外篇" || *special == "终章")
                && is_numeral_char(first)
            {
                return true;
            }
        }
    }
    false
}

fn is_separator(c: char) -> bool {
    matches!(c, '：' | ':' | '、' | '-' | '—' | '·' | '《' | '（' | '(')
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn titles(book: &Book) -> Vec<&str> {
        book.chapters.iter().map(|c| c.title.as_str()).collect()
    }

    #[test]
    fn chinese_numbered_chapters() {
        let text =
            "第一章 初入江湖\n正文一。\n第二章 风起云涌\n正文二。\n第一百二十三章 决战\n正文三。";
        let book = parse_book(text);
        assert_eq!(
            titles(&book),
            vec!["第一章 初入江湖", "第二章 风起云涌", "第一百二十三章 决战"]
        );
        assert_eq!(book.chapters[0].char_offset, 0);
        // "第一章 初入江湖\n" (9) + "正文一。\n" (5) = 14
        assert_eq!(book.chapters[1].char_offset, 14);
        assert_eq!(book.total_chars, text.chars().count());
        assert_eq!(book.total_bytes, text.len());
        // Byte offset points at the title in the source.
        let ch = &book.chapters[2];
        assert!(text[ch.byte_offset..].starts_with("第一百二十三章"));
    }

    #[test]
    fn arabic_and_fullwidth_digits() {
        let text = "第1章 开始\n甲\n第２节 继续\n乙\n第3回 再战\n丙";
        let book = parse_book(text);
        assert_eq!(
            titles(&book),
            vec!["第1章 开始", "第２节 继续", "第3回 再战"]
        );
    }

    #[test]
    fn volumes() {
        let text = "第一卷 江湖\n第一章 甲\n正文\n卷二 朝堂\n第二章 乙\n正文\n下卷：归隐\n正文";
        let book = parse_book(text);
        assert_eq!(
            titles(&book),
            vec![
                "第一卷 江湖",
                "第一章 甲",
                "卷二 朝堂",
                "第二章 乙",
                "下卷：归隐"
            ]
        );
    }

    #[test]
    fn english_chapters() {
        let text = "Chapter 1: Beginning\nbody\nCHAPTER 2\nbody\nChapter IV - Return\nbody";
        let book = parse_book(text);
        assert_eq!(
            titles(&book),
            vec!["Chapter 1: Beginning", "CHAPTER 2", "Chapter IV - Return"]
        );
    }

    #[test]
    fn special_titles() {
        let text = "楔子\n从前……\n第一章 甲\n正文\n番外一 小剧场\n正文\n终章\n正文\n后记\n谢谢。";
        let book = parse_book(text);
        assert_eq!(
            titles(&book),
            vec!["楔子", "第一章 甲", "番外一 小剧场", "终章", "后记"]
        );
    }

    #[test]
    fn front_matter_becomes_juanshou() {
        let text = "作者的话：谢谢大家。\n第一章 甲\n正文";
        let book = parse_book(text);
        assert_eq!(titles(&book), vec!["卷首", "第一章 甲"]);
        assert_eq!(book.chapters[0].char_offset, 0);
    }

    #[test]
    fn no_chapters_fallback() {
        let text = "这是一段没有章节的文字。\n第二段继续。\n第三段。";
        let book = parse_book(text);
        assert_eq!(book.chapters.len(), 1);
        assert_eq!(book.chapters[0].title, "全文");
        assert_eq!(book.chapters[0].char_offset, 0);
        assert_eq!(book.chapter_at(5).unwrap().title, "全文");
    }

    #[test]
    fn empty_book_fallback() {
        let book = parse_book("");
        assert_eq!(book.chapters.len(), 1);
        assert_eq!(book.chapters[0].title, "全文");
        assert_eq!(book.total_chars, 0);
    }

    #[test]
    fn body_sentences_not_titles() {
        // Sentence punctuation, "第一章的…", and over-long lines are body.
        assert!(!is_chapter_title("第一章的内容讲的是江湖。"));
        assert!(!is_chapter_title("他在第三章里写道"));
        assert!(!is_chapter_title("这一章结束了。"));
        let long = alloc::format!("第一章 {}", "长".repeat(80));
        assert!(!is_chapter_title(&long));
        assert!(is_chapter_title("第一章"));
        assert!(is_chapter_title("第十二回：大闹天宫"));
        assert!(is_chapter_title("序章：起源"));
        assert!(!is_chapter_title("序章开始了他的冒险之旅"));
        assert!(!is_chapter_title("Chapter One"));
    }

    #[test]
    fn indented_title_offsets() {
        let text = "正文\n\u{3000}\u{3000}第二章 乙\n正文";
        let book = parse_book(text);
        let ch = book
            .chapters
            .iter()
            .find(|c| c.title == "第二章 乙")
            .unwrap();
        assert_eq!(ch.char_offset, 5);
        assert!(text[ch.byte_offset..].starts_with("第二章"));
    }

    #[test]
    fn chapter_lookup_by_offset() {
        let text = "第一章 甲\n一二三四五\n第二章 乙\n六七八";
        let book = parse_book(text);
        assert_eq!(book.chapter_index_at(0), Some(0));
        assert_eq!(book.chapter_index_at(10), Some(0));
        let second = book.chapters[1].char_offset;
        assert_eq!(book.chapter_index_at(second), Some(1));
        assert_eq!(book.chapter_index_at(usize::MAX), Some(1));
    }
}
