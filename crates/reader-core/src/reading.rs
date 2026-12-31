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
//! - Download prompt （读完提醒，Maicy 2026-12-26): turning
//!   past the last local page while the remote （远端， the
//!   Fanqie server side) is known to hold more chapters sets
//!   a [`DownloadPrompt`] instead of only a notice. The prompt
//!   never downloads anything by itself — the firmware shows
//!   it and only the user's explicit [`DownloadChoice`]
//!   （再下100章 / 强制下载全部 / 返回书架 / 继续停留）
//!   decides; the two download choices map to the sync
//!   update flow's `force_all` flag. Remote already fully
//!   downloaded (or unknown) sets no prompt, just a notice.
//!
//! All code here is original; no external code was borrowed.

use alloc::{format, string::String, vec::Vec};

use crate::bookmark::ShelfBookmark;
use crate::layout::{find_page, paginate, LayoutConfig, Page};
use crate::settings::FontSize;

/// Footer （底栏） baseline on the 480px panel. The body must
/// end well above it: last body baseline is capped at
/// [`READING_LAST_BASELINE_MAX_PX`], leaving a clear gap so
/// the last line is never pressed against the footer text.
pub const READING_FOOTER_BASELINE_PX: u16 = 470;
/// Cap for the last body baseline (footer baseline − 24px).
/// Glyphs extend ~0.18·font below the baseline and footer
/// glyphs start ~10px above theirs, so this keeps ≥10px of
/// clear space between the last line and the footer.
pub const READING_LAST_BASELINE_MAX_PX: u16 = READING_FOOTER_BASELINE_PX - 24;

/// Reading-page geometry for a 320×480 panel at one of the
/// three font tiers (16/20/24px, [`FontSize`]): body starting
/// under the 30px top bar, footer progress line at the bottom.
/// Non-tier values snap to the nearest tier at or below the
/// next boundary (<=16 → 16, 17..=20 → 20, >20 → 24) so a
/// corrupt setting cannot produce a degenerate grid.
///
/// The character grid is centred and the side margin always
/// leaves room for one hanging kinsoku punctuation glyph
/// inside the screen (`margin_x + chars*font_px + font_px
/// <= 320`): 16px → 18 chars/line, margin 16; 20px → 14,
/// margin 20; 24px → 11, margin 28 (12 chars would leave no
/// hanging room). Line height is font + 8 (真机反馈放宽行距).
///
/// The renderer must draw with the same numbers: first baseline =
/// `margin_y_px + font_px`, line step = `line_height_px`, left
/// edge = `margin_x_px`.
pub fn reading_layout(font_px: u16) -> LayoutConfig {
    let font_px = match font_px {
        0..=16 => 16,
        17..=20 => 20,
        _ => 24,
    };
    let chars_per_line = match font_px {
        16 => 18,
        20 => 14,
        _ => 11,
    };
    let margin_x_px = (320 - chars_per_line * font_px) / 2;
    // 32 (not 34): body shifts up 2px so the last line clears
    // the footer cap without losing a line at any tier
    // (16/20/24 keep 19/16/14 lines; first glyph top stays
    // >=5px under the 30px top bar divider).
    let margin_y_px = 36;
    let line_height_px = font_px + 8;
    let first_baseline = margin_y_px + font_px;
    let lines_per_page =
        (READING_LAST_BASELINE_MAX_PX.saturating_sub(first_baseline) / line_height_px) + 1;
    LayoutConfig {
        chars_per_line,
        lines_per_page,
        indent_chars: 2,
        font_px,
        line_height_px,
        margin_x_px,
        margin_y_px,
    }
}

/// 字号档位 → 阅读版式 + 是否降级。20/24 档缺 TF 字库时
/// 按 16px 分页（[`FontSize::effective_px`]），且每页少排
/// 3 行给底部降级横幅留位（横幅压正文会遮字；少排三行
/// 后末行基线 378，横幅 y=396..452 不遮正文）。返回的
/// bool 为 true 时固件必须上屏说明需 TF 字库、已回退
/// 16px、档位保留。
pub fn reading_layout_for_tier(tier: FontSize, has_tf_tier: bool) -> (LayoutConfig, bool) {
    let degraded = tier.is_degraded(has_tf_tier);
    let mut layout = reading_layout(tier.effective_px(has_tf_tier));
    if degraded {
        layout.lines_per_page = layout.lines_per_page.saturating_sub(3).max(1);
    }
    (layout, degraded)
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

/// 「本地已读完、远端还有」提醒状态：末页试图进下一章、
/// 本地无而远端章数已知且更多时由
/// [`ReadingSession::next_page`] 产生。固件据此弹提醒屏；
/// 产生提醒本身不联网、不下载，必须用户点选
/// [`DownloadChoice`] 才走同步更新流程。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DownloadPrompt {
    /// 本地已有章数（连续计数，`0..local_chapters` 在本地）。
    pub local_chapters: u32,
    /// 远端总章数（上次目录检测/搜索结果值，恒 > 本地）。
    pub remote_chapters: u32,
}

impl DownloadPrompt {
    /// 远端还差多少章没下到本地。
    pub fn remaining(&self) -> u32 {
        self.remote_chapters.saturating_sub(self.local_chapters)
    }

    /// 提醒屏正文（本地/远端口径一眼可见）。
    pub fn message(&self, book_title: &str) -> String {
        format!(
            "《{}》本地 {} 章 / 远端 {} 章，还差 {} 章",
            book_title,
            self.local_chapters,
            self.remote_chapters,
            self.remaining()
        )
    }
}

/// 读完提醒屏上用户的点选。两条下载路都走现有同步更新
/// 流程（Wi-Fi 自动连接等归固件），区别只在是否受单次
/// 100 章上限；返回书架/继续停留不联网。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DownloadChoice {
    /// 再下 100 章：普通更新，单次最多补 100 章。
    Next100,
    /// 强制下载全部：不受 100 章上限，一次下完远端缺失。
    ForceAll,
    /// 返回书架（不下载）。
    BackToShelf,
    /// 继续停留在阅读页末页（不下载）。
    Stay,
}

impl DownloadChoice {
    /// 提醒屏按钮文案（固件绘制与命中同一顺序）。
    pub fn label(&self) -> &'static str {
        match self {
            DownloadChoice::Next100 => "再下100章",
            DownloadChoice::ForceAll => "强制下载全部",
            DownloadChoice::BackToShelf => "返回书架",
            DownloadChoice::Stay => "继续停留",
        }
    }

    /// 下载路映射到同步更新的 `force_all`：再下100章
    /// 为 `Some(false)`、强制下载全部为 `Some(true)`；
    /// 不下载的两条路为 `None`。
    pub fn force_all(&self) -> Option<bool> {
        match self {
            DownloadChoice::Next100 => Some(false),
            DownloadChoice::ForceAll => Some(true),
            DownloadChoice::BackToShelf | DownloadChoice::Stay => None,
        }
    }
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
    /// 远端总章数（书架 `remote_latest_chapter` 快照）；
    /// `None` = 还没检测过，读完时不弹下载提醒、只提示
    /// 回书架更新检测（不拿未知章数吓用户点下载）。
    remote_chapters: Option<u32>,
    /// 待用户点选的读完下载提醒；见 [`DownloadPrompt`]。
    download_prompt: Option<DownloadPrompt>,
    chapter_index: u32,
    chapter_title: String,
    /// Current chapter body, retained so a font-size change
    /// can re-paginate in place ([`ReadingSession::relayout`])
    /// without re-reading the chapter file. One chapter of
    /// text (tens of KB) in PSRAM is the accepted cost.
    chapter_body: String,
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
            remote_chapters: None,
            download_prompt: None,
            chapter_index,
            chapter_title: String::new(),
            chapter_body: String::new(),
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
        self.chapter_body = String::from(body);
        self.pages = paginate(body, &self.layout);
        self.page_index = match resume {
            Resume::Start => 0,
            Resume::End => self.pages.len().saturating_sub(1),
            Resume::CharOffset(offset) => find_page(&self.pages, offset as usize).unwrap_or(0),
        };
        self.notice = None;
        self.download_prompt = None;
    }

    /// Re-paginate the current chapter under a new layout
    /// (font-size tier changed in settings), keeping the
    /// reading position: the new page is the one containing
    /// the current page's first char offset. Notice/download
    /// prompt are cleared — they described the old pagination.
    pub fn relayout(&mut self, layout: LayoutConfig) {
        if layout == self.layout {
            return;
        }
        let offset = self.char_offset() as usize;
        self.layout = layout;
        self.pages = paginate(&self.chapter_body, &self.layout);
        self.page_index = find_page(&self.pages, offset).unwrap_or(0);
        self.notice = None;
        self.download_prompt = None;
    }

    /// Next page; at a chapter's last page this asks for the
    /// next chapter, at the book's last local page it sets the
    /// end notice instead of wrapping or loading anything.
    pub fn next_page(&mut self) -> PageTurn {
        if self.page_index + 1 < self.pages.len() {
            self.page_index += 1;
            self.notice = None;
            self.download_prompt = None;
            PageTurn::Turned
        } else if self.chapter_index + 1 < self.local_chapters {
            PageTurn::NeedChapter {
                chapter_index: self.chapter_index + 1,
                resume: Resume::Start,
            }
        } else {
            // 本地最后一章末页再往后：远端已知还有更多才
            // 弹下载提醒（不自动联网，等用户点选）；远端
            // 已下完只提示已是最新；远端未知提示回书架
            // 更新检测，不弹提醒。
            match self.remote_chapters {
                Some(remote) if remote > self.local_chapters => {
                    let prompt = DownloadPrompt {
                        local_chapters: self.local_chapters,
                        remote_chapters: remote,
                    };
                    self.download_prompt = Some(prompt);
                    self.notice = Some(format!(
                        "已读完本地最后一章：{}",
                        prompt.message(&self.book_title)
                    ));
                }
                Some(remote) => {
                    self.download_prompt = None;
                    self.notice = Some(format!(
                        "已是最新：本地 {} 章 / 远端 {} 章",
                        self.local_chapters, remote
                    ));
                }
                None => {
                    self.download_prompt = None;
                    self.notice = Some(format!(
                        "已是本地最后一章（本地 {} 章，远端章数未知），回书架更新检测",
                        self.local_chapters
                    ));
                }
            }
            PageTurn::AtEnd
        }
    }

    /// Previous page; at a chapter's first page this asks for
    /// the previous chapter opened at its last page.
    pub fn prev_page(&mut self) -> PageTurn {
        if self.page_index > 0 {
            self.page_index -= 1;
            self.notice = None;
            self.download_prompt = None;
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
        self.drop_stale_prompt();
    }

    /// Refresh the remote （远端） chapter count from the shelf
    /// snapshot. `None` = never checked.
    pub fn set_remote_chapters(&mut self, remote_chapters: Option<u32>) {
        self.remote_chapters = remote_chapters;
        self.drop_stale_prompt();
    }

    /// A prompt is only valid while the remote still holds
    /// chapters the local side lacks; a download that caught
    /// up (or a fresher remote count) retires it.
    fn drop_stale_prompt(&mut self) {
        if self.download_prompt.is_some()
            && !matches!(self.remote_chapters, Some(remote) if remote > self.local_chapters)
        {
            self.download_prompt = None;
        }
    }

    /// 待点选的读完下载提醒（固件弹提醒屏的依据）。
    pub fn download_prompt(&self) -> Option<DownloadPrompt> {
        self.download_prompt
    }

    /// 用户在提醒屏点选：清掉提醒，下载路返回同步更新
    /// 的 `force_all`（再下100章 `Some(false)`、强制
    /// 下载全部 `Some(true)`），返回书架/继续停留返回
    /// `None`（不联网）。无提醒时调用也返回 `None`。
    pub fn resolve_download_prompt(&mut self, choice: DownloadChoice) -> Option<bool> {
        self.download_prompt.take()?;
        self.notice = None;
        choice.force_all()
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

    pub fn remote_chapters(&self) -> Option<u32> {
        self.remote_chapters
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
    fn layout_grid_for_font_tiers() {
        // 三档网格：16px 18字x19行、20px 14x16、24px 11x14，
        // 字号越大每页字数越少（分页随档位重排）。
        let grids: Vec<(u16, u16, u16)> = FontSize::ALL
            .iter()
            .map(|tier| {
                let cfg = reading_layout(tier.px());
                (cfg.font_px, cfg.chars_per_line, cfg.lines_per_page)
            })
            .collect();
        assert_eq!(grids, vec![(16, 18, 17), (20, 14, 14), (24, 11, 13)]);
        // 非档位值吸附到档位，损坏设置不产生退化网格。
        assert_eq!(reading_layout(0).font_px, 16);
        assert_eq!(reading_layout(18).font_px, 20);
        assert_eq!(reading_layout(99).font_px, 24);
        for tier in FontSize::ALL {
            let cfg = reading_layout(tier.px());
            let last_baseline =
                cfg.margin_y_px + cfg.font_px + (cfg.lines_per_page - 1) * cfg.line_height_px;
            assert!(
                last_baseline <= READING_LAST_BASELINE_MAX_PX,
                "{tier:?} last baseline {last_baseline}"
            );
            // Clear gap to the footer baseline, not just
            // "above it": the last line must not look pressed
            // against the bottom bar.
            assert!(
                READING_FOOTER_BASELINE_PX - last_baseline >= 24,
                "{tier:?} footer gap {}",
                READING_FOOTER_BASELINE_PX - last_baseline
            );
            // 正文右缘 + 一个悬挂标点字格仍在屏内。
            let hanging_right = cfg.margin_x_px + cfg.chars_per_line * cfg.font_px + cfg.font_px;
            assert!(
                hanging_right <= 320,
                "{tier:?} hanging right {hanging_right}"
            );
            assert_eq!(cfg.line_height_px, cfg.font_px + 8);
        }
    }

    #[test]
    fn layout_for_tier_degrades_without_tf() {
        // 有 TF 档：真字号分页，不降级。
        for tier in FontSize::ALL {
            let (cfg, degraded) = reading_layout_for_tier(tier, true);
            assert!(!degraded);
            assert_eq!(cfg, reading_layout(tier.px()));
        }
        // 16px 无 TF 也不降级（内置兜底）。
        let (cfg, degraded) = reading_layout_for_tier(FontSize::Px16, false);
        assert!(!degraded);
        assert_eq!(cfg.font_px, 16);
        assert_eq!(cfg.lines_per_page, 17);
        // 20/24 无 TF：回退 16px 分页且少排 3 行给降级
        // 横幅留位，末行基线在横幅顶（396）之上。
        for tier in [FontSize::Px20, FontSize::Px24] {
            let (cfg, degraded) = reading_layout_for_tier(tier, false);
            assert!(degraded, "{tier:?}");
            assert_eq!(cfg.font_px, 16);
            assert_eq!(cfg.chars_per_line, 18);
            assert_eq!(cfg.lines_per_page, 14);
            let last_baseline =
                cfg.margin_y_px + cfg.font_px + (cfg.lines_per_page - 1) * cfg.line_height_px;
            assert!(
                last_baseline < 396,
                "{tier:?} last baseline {last_baseline}"
            );
        }
    }

    #[test]
    fn relayout_repaginates_and_keeps_position() {
        let mut s = open(1, 0, Resume::Start);
        assert_eq!(s.layout().font_px, 16);
        let pages16 = s.page_count();
        assert_eq!(s.next_page(), PageTurn::Turned);
        let offset = s.char_offset();
        assert!(offset > 0);
        // 切 24px：页数变多，当前页仍包含原位置偏移。
        s.relayout(reading_layout(24));
        assert_eq!(s.layout().font_px, 24);
        assert!(
            s.page_count() > pages16,
            "24px pages {} > 16px {pages16}",
            s.page_count()
        );
        let page = s.current_page().expect("page");
        assert!(page.char_offset <= offset as usize);
        let next_offset = s
            .pages
            .get(s.page_index() + 1)
            .map_or(usize::MAX, |p| p.char_offset);
        assert!(
            (offset as usize) < next_offset,
            "offset stays on current page"
        );
        // 切回 16px 回到原分页；同版式 relayout 是空操作。
        s.relayout(reading_layout(16));
        assert_eq!(s.page_count(), pages16);
        let page_index = s.page_index();
        s.relayout(reading_layout(16));
        assert_eq!(s.page_index(), page_index);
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

    /// Walk to the last local page, then try to turn past it.
    fn turn_past_local_end(s: &mut ReadingSession) -> PageTurn {
        loop {
            match s.next_page() {
                PageTurn::Turned => {}
                PageTurn::NeedChapter { chapter_index, .. } => {
                    s.load_chapter(chapter_index, &chapter("下一章", 6), Resume::Start);
                }
                other => return other,
            }
        }
    }

    #[test]
    fn finished_local_with_remote_more_prompts_download() {
        // 本地 2 章、远端 1496 章：读完末页再翻 → 下载
        // 提醒（本地/远端/还差章数齐全），不自动下载。
        let mut s = open(2, 0, Resume::Start);
        s.set_remote_chapters(Some(1496));
        assert_eq!(s.download_prompt(), None);
        assert_eq!(turn_past_local_end(&mut s), PageTurn::AtEnd);
        let prompt = s.download_prompt().expect("prompt set");
        assert_eq!(prompt.local_chapters, 2);
        assert_eq!(prompt.remote_chapters, 1496);
        assert_eq!(prompt.remaining(), 1494);
        assert!(prompt
            .message("山外山")
            .contains("本地 2 章 / 远端 1496 章"));
        assert!(s.notice().unwrap().contains("远端 1496 章"));
        // 两条下载路：再下100章守上限、强制下载全部不受限。
        assert_eq!(
            s.resolve_download_prompt(DownloadChoice::Next100),
            Some(false)
        );
        assert_eq!(s.download_prompt(), None);
        assert_eq!(s.next_page(), PageTurn::AtEnd);
        assert!(s.download_prompt().is_some(), "再翻末页重新提醒");
        assert_eq!(
            s.resolve_download_prompt(DownloadChoice::ForceAll),
            Some(true)
        );
        // 不下载的两条路：返回书架/继续停留都不联网。
        assert_eq!(s.next_page(), PageTurn::AtEnd);
        assert_eq!(s.resolve_download_prompt(DownloadChoice::Stay), None);
        assert_eq!(s.next_page(), PageTurn::AtEnd);
        assert_eq!(s.resolve_download_prompt(DownloadChoice::BackToShelf), None);
        assert_eq!(s.download_prompt(), None);
        // 按钮文案与选择一一对应（固件绘制口径）。
        assert_eq!(DownloadChoice::Next100.label(), "再下100章");
        assert_eq!(DownloadChoice::ForceAll.label(), "强制下载全部");
    }

    #[test]
    fn finished_local_up_to_date_or_unknown_no_prompt() {
        // 远端已下完（本地=远端）：不提醒，提示已是最新。
        let mut s = open(1, 0, Resume::Start);
        s.set_remote_chapters(Some(1));
        assert_eq!(turn_past_local_end(&mut s), PageTurn::AtEnd);
        assert_eq!(s.download_prompt(), None);
        assert!(s.notice().unwrap().contains("已是最新"));
        assert!(s.notice().unwrap().contains("本地 1 章 / 远端 1 章"));
        // 远端未知：不弹提醒，提示回书架更新检测。
        let mut s = open(1, 0, Resume::Start);
        assert_eq!(s.remote_chapters(), None);
        assert_eq!(turn_past_local_end(&mut s), PageTurn::AtEnd);
        assert_eq!(s.download_prompt(), None);
        assert!(s.notice().unwrap().contains("远端章数未知"));
        // 远端缩水（本地比远端多）同样不提醒、不删本地。
        let mut s = open(3, 0, Resume::Start);
        s.set_remote_chapters(Some(2));
        assert_eq!(turn_past_local_end(&mut s), PageTurn::AtEnd);
        assert_eq!(s.download_prompt(), None);
        assert_eq!(s.local_chapters(), 3);
    }

    #[test]
    fn prompt_cleared_by_turning_back_or_catching_up() {
        let mut s = open(1, 0, Resume::Start);
        s.set_remote_chapters(Some(10));
        assert_eq!(turn_past_local_end(&mut s), PageTurn::AtEnd);
        assert!(s.download_prompt().is_some());
        // 往回翻一页：提醒作废。
        assert_eq!(s.prev_page(), PageTurn::Turned);
        assert_eq!(s.download_prompt(), None);
        // 下载追平远端后刷新章数：提醒自动退休。
        assert_eq!(turn_past_local_end(&mut s), PageTurn::AtEnd);
        assert!(s.download_prompt().is_some());
        s.set_local_chapters(10);
        assert_eq!(s.download_prompt(), None);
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
