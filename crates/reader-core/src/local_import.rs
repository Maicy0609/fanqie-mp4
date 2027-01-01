//! TF 卡本地 TXT 书发现与导入规划（纯逻辑）。
//!
//! 用户把 `.txt` 直接拷到 TF 卡根目录、`books/` 或 `book/`
//! 就应该能在书架看到——旧逻辑只认 `/sdcard/shelf/index.txt`
//! 索引里登记过的书，直接拷的书没人扫描、书架永远是空的
//! （Maicy 2027-01-01 真机反馈）。本模块只做可单测的判定：
//! 哪些文件名算候选、书名/id 怎么定、哪些还没导入、流式
//! 切章的边界判定。目录遍历与文件读写在 firmware 层，
//! 大文件逐行流式处理、不全载 RAM。
//!
//! 导入形态与同步下载的书共用一套存储：切章后写
//! `/sdcard/books/<book_id>/<chapter_index>.txt`（首行标题），
//! 书架索引登记 `local_latest = 章数`。本地书 id 带
//! `local-` 前缀，与远端纯数字 book_id 天然分开：联网更新
//! 必须跳过本地书（没有远端目录可查）。

use alloc::{format, string::String, vec::Vec};

use crate::book::is_chapter_title;

/// 扫描目录（相对 `/sdcard`，`""` = 根目录）。只扫直接
/// 子文件：`books/<book_id>/` 下的章节文件不算候选书。
pub const SCAN_DIRS: [&str; 3] = ["", "books", "book"];

/// 本地导入书 id 前缀。远端 book_id 是纯数字，前缀保证
/// 两类书永不撞 id，更新/同步层靠它跳过本地书。
pub const LOCAL_ID_PREFIX: &str = "local-";

/// 单章落盘字节上限（UTF-8 转换后计）：无章节标题的整本
/// 或超长章按此切成续章，避免阅读时单章文件过大吃 RAM
/// （`load_local_chapter` 上限 2MiB，这里留足余量）。
pub const MAX_CHAPTER_BYTES: usize = 200_000;

/// 一个待导入候选文件（firmware 遍历目录后填）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportCandidate {
    /// 所在扫描目录（`""`/`"books"`/`"book"`）。
    pub dir: String,
    /// 文件名（含扩展名，原样保留大小写供打开文件）。
    pub file_name: String,
    pub size_bytes: u64,
}

impl ImportCandidate {
    /// 书名 = 文件名去掉 `.txt` 扩展名并去首尾空白；
    /// 去完为空时给占位名，不画空白行。
    pub fn title(&self) -> String {
        title_from_file_name(&self.file_name)
    }

    /// 稳定 id：由目录+文件名（大小写不敏感，FAT 语义）
    /// 哈希而来。同一个文件重启后 id 不变、不会重复导入；
    /// 文件改名视为新书（旧条目可长按删除）。
    pub fn book_id(&self) -> String {
        local_book_id(&self.dir, &self.file_name)
    }
}

/// 文件名是否算本地书候选：`.txt`（大小写不敏感）、
/// 非隐藏文件、主名非空。空文件由调用方按 size 过滤
/// （这里只看名字）。
pub fn is_importable_txt_name(file_name: &str) -> bool {
    if file_name.starts_with('.') {
        return false;
    }
    let lower = file_name.to_ascii_lowercase();
    let Some(stem) = lower.strip_suffix(".txt") else {
        return false;
    };
    !stem.trim().is_empty()
}

/// 书名 = 文件名去扩展名。只去最后一段 `.txt`
/// （`a.b.txt` → `a.b`）。
pub fn title_from_file_name(file_name: &str) -> String {
    let stem = match file_name.rfind('.') {
        Some(pos) if file_name[pos..].eq_ignore_ascii_case(".txt") => &file_name[..pos],
        _ => file_name,
    };
    let title = stem.trim();
    if title.is_empty() {
        String::from("未命名")
    } else {
        String::from(title)
    }
}

/// 本地书 id：FNV-1a 64 位哈希目录+文件名（小写归一）。
pub fn local_book_id(dir: &str, file_name: &str) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in dir
        .bytes()
        .chain(core::iter::once(b'/'))
        .chain(file_name.bytes())
    {
        hash ^= u64::from(byte.to_ascii_lowercase());
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{LOCAL_ID_PREFIX}{hash:016x}")
}

/// 是否本地导入书（联网更新/账号同步须跳过）。
pub fn is_local_book_id(book_id: &str) -> bool {
    book_id.starts_with(LOCAL_ID_PREFIX)
}

/// 导入规划：从候选里挑还没在书架上的，按书名排序
/// （新导入的书在书架里顺序稳定），同 id 去重（同一
/// 文件被两个扫描目录重复报时只导一次）。空文件
/// （size=0）不导入——没有正文的书打开只会报错。
pub fn plan_import(
    candidates: &[ImportCandidate],
    existing_book_ids: &[&str],
) -> Vec<ImportCandidate> {
    let mut planned: Vec<ImportCandidate> = Vec::new();
    for candidate in candidates {
        if candidate.size_bytes == 0 || !is_importable_txt_name(&candidate.file_name) {
            continue;
        }
        let id = candidate.book_id();
        if existing_book_ids.contains(&id.as_str()) {
            continue;
        }
        if planned.iter().any(|c: &ImportCandidate| c.book_id() == id) {
            continue;
        }
        planned.push(candidate.clone());
    }
    planned.sort_by(|a, b| {
        a.title()
            .cmp(&b.title())
            .then(a.book_id().cmp(&b.book_id()))
    });
    planned
}

/// 流式切章判定：逐行喂入，返回这一行是否开启新章
/// （含新章标题）。调用方负责把行写进当前章文件；
/// 开启新章时先收尾上一章文件、再以返回的标题开新文件，
/// 当前行若是标题行本身不要重复写进正文
/// （[`ChapterSplitter::line_is_title`] 区分）。
///
/// 规则与 [`crate::book::parse_book`] 一致：标题行识别
/// 共用 [`is_chapter_title`]；首章前有正文 → `卷首`；
/// 全文无标题 → `全文` 一章；单章超
/// [`MAX_CHAPTER_BYTES`] 在行边界切续章
/// （标题加 `（续N）`），保证每章文件有界。
#[derive(Debug, Default)]
pub struct ChapterSplitter {
    /// 已开启的章数。
    chapters_started: u32,
    /// 当前章标题（续章切分时派生）。
    current_title: String,
    /// 当前章已写入字节（标题+正文，调用方按行长累加
    /// 经 [`ChapterSplitter::note_written`] 回报；这里
    /// 在 feed 时按行长预估，够切分判定用）。
    current_bytes: usize,
    /// 当前章是第几段续章（0 = 原章）。
    continuation: u32,
    /// 上一行 feed 是否为标题行。
    last_line_was_title: bool,
}

impl ChapterSplitter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn chapters_started(&self) -> u32 {
        self.chapters_started
    }

    /// 上一行是不是标题行（调用方据此决定要不要把
    /// 该行写进正文：标题已由章文件首行承载）。
    pub fn line_is_title(&self) -> bool {
        self.last_line_was_title
    }

    /// 喂一行（不含换行符）。返回 `Some(标题)` 表示
    /// 从这一行开启新章；`None` 表示并入当前章。
    /// 空行在首章开启前不触发开章（卷首不收纯空行）。
    pub fn feed_line(&mut self, line: &str) -> Option<String> {
        let trimmed =
            line.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\u{3000}' | '\u{FEFF}'));
        self.last_line_was_title = false;
        if self.chapters_started == 0 {
            if trimmed.is_empty() {
                return None;
            }
            if is_chapter_title(trimmed) {
                self.last_line_was_title = true;
                return Some(self.start_chapter(String::from(trimmed), line.len()));
            }
            // 首章前正文：先开卷首；若全文最终无标题，
            // 卷首即全文（标题口径与 parse_book 的卷首一致，
            // 无标题时 parse_book 叫全文，这里流式无法预知
            // 后面有没有标题，统一卷首不丢字）。
            let title = self.start_chapter(String::from("卷首"), 0);
            self.current_bytes += line.len() + 1;
            return Some(title);
        }
        if is_chapter_title(trimmed) {
            self.last_line_was_title = true;
            return Some(self.start_chapter(String::from(trimmed), line.len()));
        }
        if self.current_bytes >= MAX_CHAPTER_BYTES && !trimmed.is_empty() {
            self.continuation += 1;
            let base = strip_continuation_suffix(&self.current_title);
            let title = format!("{base}（续{}）", self.continuation);
            let started = self.start_chapter_keep_continuation(title, 0);
            self.current_bytes += line.len() + 1;
            return Some(started);
        }
        self.current_bytes += line.len() + 1;
        None
    }

    fn start_chapter(&mut self, title: String, title_bytes: usize) -> String {
        self.continuation = 0;
        self.start_chapter_keep_continuation(title, title_bytes)
    }

    fn start_chapter_keep_continuation(&mut self, title: String, title_bytes: usize) -> String {
        self.chapters_started += 1;
        self.current_title = title.clone();
        // 章文件首行标题+空行计入本章字节。
        self.current_bytes = title.len() + 2 + title_bytes.min(title.len());
        title
    }
}

fn strip_continuation_suffix(title: &str) -> &str {
    // 「X（续2）」→「X」；非续章标题原样返回。
    if let Some(pos) = title.rfind("（续") {
        if title.ends_with('）') {
            return &title[..pos];
        }
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn candidate(dir: &str, name: &str, size: u64) -> ImportCandidate {
        ImportCandidate {
            dir: String::from(dir),
            file_name: String::from(name),
            size_bytes: size,
        }
    }

    #[test]
    fn candidate_names() {
        assert!(is_importable_txt_name("剑来.txt"));
        assert!(is_importable_txt_name("Book.TXT"));
        assert!(is_importable_txt_name("a.b.txt"));
        assert!(!is_importable_txt_name("book.epub"));
        assert!(!is_importable_txt_name(".hidden.txt"));
        assert!(!is_importable_txt_name(".txt"));
        assert!(!is_importable_txt_name("  .txt"));
        assert!(!is_importable_txt_name("noext"));
    }

    #[test]
    fn titles_from_file_names() {
        assert_eq!(title_from_file_name("剑来.txt"), "剑来");
        assert_eq!(title_from_file_name("a.b.TXT"), "a.b");
        assert_eq!(title_from_file_name("  空格书 .txt"), "空格书");
        assert_eq!(title_from_file_name(".txt"), "未命名");
    }

    #[test]
    fn local_ids_stable_and_distinct() {
        let a = local_book_id("", "剑来.txt");
        assert_eq!(a, local_book_id("", "剑来.txt"));
        // FAT 大小写不敏感：改大小写不算新书。
        assert_eq!(local_book_id("", "Book.txt"), local_book_id("", "book.TXT"));
        assert_ne!(a, local_book_id("books", "剑来.txt"));
        assert_ne!(a, local_book_id("", "雪中.txt"));
        assert!(is_local_book_id(&a));
        assert!(!is_local_book_id("7143038691944959011"));
    }

    #[test]
    fn plan_skips_existing_empty_and_dupes() {
        let candidates = vec![
            candidate("", "乙书.txt", 100),
            candidate("books", "甲书.txt", 100),
            candidate("", "空书.txt", 0),
            candidate("", "乙书.txt", 100),
            candidate("book", "丙.epub", 100),
        ];
        let existing = candidate("books", "甲书.txt", 1).book_id();
        let planned = plan_import(&candidates, &[existing.as_str()]);
        assert_eq!(planned.len(), 1);
        assert_eq!(planned[0].title(), "乙书");
        // 无既有书时按书名排序导入。
        let planned = plan_import(&candidates, &[]);
        let titles: Vec<String> = planned.iter().map(|c| c.title()).collect();
        assert_eq!(titles, vec![String::from("乙书"), String::from("甲书")]);
    }

    #[test]
    fn splitter_chapters_and_front_matter() {
        let mut s = ChapterSplitter::new();
        assert_eq!(s.feed_line(""), None);
        assert_eq!(s.feed_line("作者的话"), Some(String::from("卷首")));
        assert!(!s.line_is_title());
        assert_eq!(s.feed_line("正文"), None);
        assert_eq!(
            s.feed_line("第一章 初入江湖"),
            Some(String::from("第一章 初入江湖"))
        );
        assert!(s.line_is_title());
        assert_eq!(s.feed_line("正文一"), None);
        assert_eq!(
            s.feed_line("第二章 风起"),
            Some(String::from("第二章 风起"))
        );
        assert_eq!(s.chapters_started(), 3);
    }

    #[test]
    fn splitter_no_titles_single_chapter() {
        let mut s = ChapterSplitter::new();
        assert_eq!(s.feed_line("只有正文"), Some(String::from("卷首")));
        assert_eq!(s.feed_line("继续正文"), None);
        assert_eq!(s.chapters_started(), 1);
    }

    #[test]
    fn splitter_long_chapter_continues() {
        let mut s = ChapterSplitter::new();
        assert_eq!(
            s.feed_line("第一章 长章"),
            Some(String::from("第一章 长章"))
        );
        let long_line = "字".repeat(1000); // 3000 bytes
        let mut starts = Vec::new();
        for _ in 0..200 {
            if let Some(title) = s.feed_line(&long_line) {
                starts.push(title);
            }
        }
        // 200*3001 ≈ 600KB → 至少切出两个续章，标题递增。
        assert!(starts.len() >= 2, "starts={starts:?}");
        assert_eq!(starts[0], "第一章 长章（续1）");
        assert_eq!(starts[1], "第一章 长章（续2）");
    }
}
