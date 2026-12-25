//! Local-chapter reading session: pagination + page/chapter turns.
//!
//! The firmware owns storage (TF card files
//! `/sdcard/books/<book_id>/<chapter_index>.txt`, written by the
//! sync layer as `title\n\nparagraph\nparagraph…`) and rendering;
//! this module owns the pure state machine in between:
//!
//! - [`split_chapter_text`] separates the title line from the body.
//! - [`ReadingSession`] holds one open book, the current chapter's
//!   paginated pages ([`crate::layout::paginate`]) and the current
//!   page. Page turns that cross a chapter boundary do **not**
//!   load anything themselves — they return
//!   [`PageTurn::NeedChapter`] and the caller loads that chapter's
//!   text and hands it back via [`ReadingSession::load_chapter`].
//!   A failed load therefore leaves the session exactly where it
//!   was, with a notice for the screen.
//! - Chapter counts follow the shelf semantics
//!   ([`crate::shelf`]): `local_chapters == N` means chapter
//!   indices `0..N` are present locally. Turning past the last
//!   local chapter (or before the first) is a notice, not a wrap.
//!
//! All code here is original; no external code was borrowed.

use alloc::{format, string::String, vec::Vec};

use crate::bookmark::ShelfBookmark;
use crate::layout::{find_page, paginate, LayoutConfig, Page};

/// Reading-page geometry for a 320×480 panel: 12px side margins
/// (room for one hanging kinsoku punctuation glyph inside the
/// screen), body starting under the 30px top bar, footer progress
/// line at the bottom. `font_px` comes from the settings font
/// level (14/16/18/20); anything else is clamped into that range
/// so a corrupt setting cannot produce a degenerate grid.
///
/// The renderer must draw with the same numbers: first baseline =
/// `margin_y_px + font_px`, line step = `line_height_px`, left
/// edge = `margin_x_px`.
pub fn reading_layout(font_px: u16) -> LayoutConfig {
    let font_px = font_px.clamp(14, 20);
    let margin_x_px = 12;
    let margin_y_px = 34;
    let line_height_px = font_px + 6;
    // Body baselines run from margin_y+font to at most 452
    // (footer baseline sits at 470).
    let first_baseline = margin_y_px + font_px;
    let lines_per_page = (452u16.saturating_sub(first_baseline) / line_height_px) + 1;
    LayoutConfig {
        chars_per_line: (320 - 2 * margin_x_px) / font_px,
        lines_per_page,
        indent_chars: 2,
        font_px,
        line_height_px,
        margin_x_px,
        margin_y_px,
    }
}

/// Split a stored chapter file into `(title, body)`.
///
/// The sync layer writes `title\n\n` followed by one paragraph
/// per line. Anything that does not match that shape (no blank
/// second line, empty first line) is treated as body-only with an
/// empty title — a hand-copied TXT chapter must still read.
pub fn split_chapter_text(text: &str) -> (String, &str) {
    let mut lines = text.splitn(3, '\n');
    let first = lines.next().unwrap_or("");
    let second = lines.next();
    match second {
        Some(second) if second.trim_end_matches('\r').is_empty() && !first.trim().is_empty() => {
            let body = lines.next().unwrap_or("");
            (String::from(first.trim_end_matches('\r').trim()), body)
        }
        _ => (String::new(), text),
    }
}

/// Where a freshly loaded chapter should open.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resume {
    /// First page (opening a book, turning into the next chapter).
    Start,
    /// Last page (turning back into the previous chapter).
    End,
    /// Page containing this char offset (bookmark restore;
    /// offsets past the end clamp to the last page).
    CharOffset(u32),
}

/// Outcome of a page-turn request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PageTurn {
    /// Turned within the current chapter.
    Turned,
    /// The turn crosses into another chapter: the caller must
    /// load `chapter_index`'s text and call
    /// [`ReadingSession::load_chapter`] with `resume`. The
    /// session has not moved yet.
    NeedChapter { chapter_index: u32, resume: Resume },
    /// Already at the first page of the first local chapter;
    /// a notice was set for the screen.
    AtStart,
    /// Already at the last page of the last local chapter;
    /// a notice was set for the screen.
    AtEnd,
}

/// One open book being read from local chapters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadingSession {
    /// Position on the shelf (bookmark identity, see
    /// [`ShelfBookmark`]).
    shelf_index: usize,
    book_id: String,
    book_title: String,
    /// Chapters `0..local_chapters` are present locally.
    local_chapters: u32,
    chapter_index: u32,
    chapter_title: String,
    pages: Vec<Page>,
    page_index: usize,
    /// Screen notice （已是最后一章 / 本地无此章…), cleared by the
    /// next successful turn or chapter load.
    notice: Option<String>,
    layout: LayoutConfig,
}

impl ReadingSession {
    /// Open `chapter_text` (the stored file contents for
    /// `chapter_index`) at `resume`. The caller guarantees
    /// `chapter_index < local_chapters` and that the text really
    /// came from that chapter.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        shelf_index: usize,
        book_id: String,
        book_title: String,
        local_chapters: u32,
        chapter_index: u32,
        chapter_text: &str,
        layout: LayoutConfig,
        resume: Resume,
    ) -> Self {
        let mut session = Self {
            shelf_index,
            book_id,
            book_title,
            local_chapters,
            chapter_index,
            chapter_title: String::new(),
            pages: Vec::new(),
            page_index: 0,
            notice: None,
            layout,
        };
        session.load_chapter(chapter_index, chapter_text, resume);
        session
    }

    /// Replace the current chapter with loaded text. Used for
    /// chapter-crossing turns and for the initial open.
    pub fn load_chapter(&mut self, chapter_index: u32, chapter_text: &str, resume: Resume) {
        let (title, body) = split_chapter_text(chapter_text);
        self.chapter_title = if title.is_empty() {
            format!("第 {} 章", chapter_index + 1)
        } else {
            title
        };
        self.chapter_index = chapter_index;
        self.pages = paginate(body, &self.layout);
        self.page_index = match resume {
            Resume::Start => 0,
            Resume::End => self.pages.len().saturating_sub(1),
            Resume::CharOffset(offset) => find_page(&self.pages, offset as usize).unwrap_or(0),
        };
        self.notice = None;
    }

    /// Next page; at a chapter's last page this asks for the
    /// next chapter, at the book's last local page it sets the
    /// end notice instead of wrapping or loading anything.
    pub fn next_page(&mut self) -> PageTurn {
        if self.page_index + 1 < self.pages.len() {
            self.page_index += 1;
            self.notice = None;
            PageTurn::Turned
        } else if self.chapter_index + 1 < self.local_chapters {
            PageTurn::NeedChapter {
                chapter_index: self.chapter_index + 1,
                resume: Resume::Start,
            }
        } else {
            self.notice = Some(format!(
                "已是本地最后一章（共 {} 章），同步更新可下载新章节",
                self.local_chapters
            ));
            PageTurn::AtEnd
        }
    }

    /// Previous page; at a chapter's first page this asks for
    /// the previous chapter opened at its last page.
    pub fn prev_page(&mut self) -> PageTurn {
        if self.page_index > 0 {
            self.page_index -= 1;
            self.notice = None;
            PageTurn::Turned
        } else if self.chapter_index > 0 {
            PageTurn::NeedChapter {
                chapter_index: self.chapter_index - 1,
                resume: Resume::End,
            }
        } else {
            self.notice = Some(String::from("已是第一章第一页"));
            PageTurn::AtStart
        }
    }

    /// Record a failed chapter load as the screen notice. The
    /// session stays on the current page.
    pub fn note_load_failed(&mut self, message: String) {
        self.notice = Some(message);
    }

    /// Refresh the local chapter count (a sync update may have
    /// downloaded more chapters while this book was open).
    pub fn set_local_chapters(&mut self, local_chapters: u32) {
        self.local_chapters = local_chapters;
    }

    /// Bookmark for the current position, for the single-u64
    /// NVS entry. `None` only if the shelf index no longer fits
    /// the packed format (>1023 books).
    pub fn bookmark(&self) -> Option<ShelfBookmark> {
        ShelfBookmark::new(
            self.shelf_index,
            &self.book_id,
            self.chapter_index,
            self.char_offset(),
        )
    }

    /// Char offset of the current page's first line within the
    /// chapter body (what the bookmark stores).
    pub fn char_offset(&self) -> u32 {
        self.current_page()
            .map_or(0, |page| page.char_offset.min(u32::MAX as usize) as u32)
    }

    pub fn shelf_index(&self) -> usize {
        self.shelf_index
    }

    pub fn book_id(&self) -> &str {
        &self.book_id
    }

    pub fn book_title(&self) -> &str {
        &self.book_title
    }

    pub fn local_chapters(&self) -> u32 {
        self.local_chapters
    }

    pub fn chapter_index(&self) -> u32 {
        self.chapter_index
    }

    pub fn chapter_title(&self) -> &str {
        &self.chapter_title
    }

    pub fn page_index(&self) -> usize {
        self.page_index
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn current_page(&self) -> Option<&Page> {
        self.pages.get(self.page_index)
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn layout(&self) -> LayoutConfig {
        self.layout
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{string::ToString, vec};

    fn chapter(title: &str, paragraphs: usize) -> String {
        let mut text = format!("{title}\n\n");
        for i in 0..paragraphs {
            text.push_str(&"山".repeat(85));
            text.push_str(&format!("第{i}段。\n"));
        }
        text
    }

    fn open(local: u32, chapter_index: u32, resume: Resume) -> ReadingSession {
        ReadingSession::open(
            0,
            "111".to_string(),
            "山外山".to_string(),
            local,
            chapter_index,
            &chapter("第一章 起点", 6),
            reading_layout(16),
            resume,
        )
    }

    #[test]
    fn layout_grid_for_font_levels() {
        // 16px default: 18 chars/line (288px + 12px margins,
        // hanging punctuation still on screen), 19 lines.
        let cfg = reading_layout(16);
        assert_eq!((cfg.chars_per_line, cfg.lines_per_page), (18, 19));
        assert_eq!(reading_layout(14).chars_per_line, 21);
        assert_eq!(reading_layout(20).chars_per_line, 14);
        // Corrupt levels clamp instead of degenerating.
        assert_eq!(reading_layout(0).font_px, 14);
        assert_eq!(reading_layout(99).font_px, 20);
        // Body must end above the footer for every level.
        for px in [14, 16, 18, 20] {
            let cfg = reading_layout(px);
            let last_baseline =
                cfg.margin_y_px + cfg.font_px + (cfg.lines_per_page - 1) * cfg.line_height_px;
            assert!(last_baseline <= 452, "{px}px last baseline {last_baseline}");
            let text_right = cfg.margin_x_px + cfg.chars_per_line * cfg.font_px;
            assert!(text_right <= 320, "{px}px text right {text_right}");
        }
    }

    #[test]
    fn split_title_and_body() {
        let (title, body) = split_chapter_text("第一章 起点\n\n正文一。\n正文二。\n");
        assert_eq!(title, "第一章 起点");
        assert_eq!(body, "正文一。\n正文二。\n");
        // No blank second line: everything is body.
        let (title, body) = split_chapter_text("正文一。\n正文二。");
        assert_eq!(title, "");
        assert_eq!(body, "正文一。\n正文二。");
        // Empty / title-only files do not panic.
        assert_eq!(split_chapter_text("").0, "");
        assert_eq!(split_chapter_text("只有标题\n\n").1, "");
        // CRLF tolerated.
        assert_eq!(split_chapter_text("标题\r\n\r\n正文").0, "标题");
    }

    #[test]
    fn turns_within_and_across_chapters() {
        let mut s = open(3, 0, Resume::Start);
        assert_eq!(s.chapter_title(), "第一章 起点");
        assert!(s.page_count() >= 2, "fixture chapter spans pages");
        // Walk to the chapter end, then cross into chapter 2.
        while s.page_index() + 1 < s.page_count() {
            assert_eq!(s.next_page(), PageTurn::Turned);
        }
        assert_eq!(
            s.next_page(),
            PageTurn::NeedChapter {
                chapter_index: 1,
                resume: Resume::Start
            }
        );
        // Session has not moved until the caller loads the text.
        assert_eq!(s.chapter_index(), 0);
        s.load_chapter(1, &chapter("第二章 雾桥", 6), Resume::Start);
        assert_eq!((s.chapter_index(), s.page_index()), (1, 0));
        assert_eq!(s.chapter_title(), "第二章 雾桥");
        // Back across the boundary lands on chapter 1's last page.
        assert_eq!(
            s.prev_page(),
            PageTurn::NeedChapter {
                chapter_index: 0,
                resume: Resume::End
            }
        );
        s.load_chapter(0, &chapter("第一章 起点", 6), Resume::End);
        assert_eq!(s.page_index(), s.page_count() - 1);
    }

    #[test]
    fn ends_of_book_set_notices_not_wrap() {
        let mut s = open(1, 0, Resume::Start);
        assert_eq!(s.prev_page(), PageTurn::AtStart);
        assert!(s.notice().unwrap().contains("第一章"));
        while s.page_index() + 1 < s.page_count() {
            assert_eq!(s.next_page(), PageTurn::Turned);
            assert_eq!(s.notice(), None, "successful turn clears notice");
        }
        assert_eq!(s.next_page(), PageTurn::AtEnd);
        assert!(s.notice().unwrap().contains("最后一章"));
        // Still on the last page; repeated turns keep the notice.
        assert_eq!(s.next_page(), PageTurn::AtEnd);
        assert_eq!(s.page_index(), s.page_count() - 1);
    }

    #[test]
    fn resume_by_char_offset_and_bookmark_round_trip() {
        let mut s = open(3, 0, Resume::Start);
        assert_eq!(s.next_page(), PageTurn::Turned);
        let offset = s.char_offset();
        assert!(offset > 0);
        let bookmark = s.bookmark().expect("packs");
        assert_eq!(bookmark.chapter_index, 0);
        assert_eq!(bookmark.char_offset, offset);
        // Reopening at the stored offset lands on the same page.
        let restored = open(3, 0, Resume::CharOffset(offset));
        assert_eq!(restored.page_index(), s.page_index());
        // Offset past the end clamps to the last page.
        let clamped = open(3, 0, Resume::CharOffset(u32::MAX));
        assert_eq!(clamped.page_index(), clamped.page_count() - 1);
    }

    #[test]
    fn load_failure_keeps_position() {
        let mut s = open(3, 0, Resume::End);
        let (chapter, page) = (s.chapter_index(), s.page_index());
        assert!(matches!(s.next_page(), PageTurn::NeedChapter { .. }));
        s.note_load_failed("本地无第 2 章文件，先同步更新".to_string());
        assert_eq!((s.chapter_index(), s.page_index()), (chapter, page));
        assert!(s.notice().unwrap().contains("本地无第 2 章"));
    }

    #[test]
    fn empty_chapter_still_one_page() {
        let s = ReadingSession::open(
            0,
            "111".to_string(),
            "山外山".to_string(),
            1,
            0,
            "第一章 空\n\n",
            reading_layout(16),
            Resume::Start,
        );
        assert_eq!(s.page_count(), 1);
        let _ = vec![s];
    }
}
