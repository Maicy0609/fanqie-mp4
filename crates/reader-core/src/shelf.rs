//! Local bookshelf model: books the user added on-device, how many
//! chapters are already downloaded to the TF card, and how many the
//! remote service last reported — plus the pure update planning and
//! the hand-written TF index file format.
//!
//! This module is deliberately network-free and dependency-free (the
//! crate-wide rule). The sync layer (`sync-client`) fills in
//! [`LocalBook::remote_latest_chapter`] after checking a book's
//! directory and downloads the chapters [`LocalBook::pending_range`]
//! reports; this module only owns the model, the plan, and the
//! on-disk index encoding. Firmware owns the actual TF card I/O:
//! it reads the index file into a `&str`, hands it to
//! [`Shelf::parse_index`], and writes [`Shelf::to_index_string`]
//! back after changes.
//!
//! # Chapter-count semantics (read before using the numbers)
//!
//! Both chapter fields are **counts of contiguous chapters from the
//! start of the book**, not chapter ids and not "the newest chapter
//! number the user has read":
//!
//! - `local_latest_chapter == N` means chapters `1..=N` (directory
//!   indices `0..N`) are present locally, in order, with no gaps.
//!   `0` means nothing downloaded yet.
//! - `remote_latest_chapter == Some(M)` means the remote directory
//!   last reported `M` chapters total. `None` means "never checked"
//!   (or the check failed) — unknown, **not** zero.
//!
//! The contiguous-from-start invariant is what makes the update
//! plan a single range. Whoever downloads chapters must therefore
//! fetch them in order and only advance `local_latest_chapter`
//! across chapters actually persisted (see
//! [`Shelf::mark_downloaded`], which never moves the count
//! backwards).
//!
//! # TF index file format (`FQSHELF/1`)
//!
//! One book per line, tab-separated, UTF-8, `\n` line endings
//! (`\r\n` tolerated on read). First line is the version header:
//!
//! ```text
//! FQSHELF/1
//! <book_id>\t<local_latest>\t<remote_latest|->\t<word_count|->\t<chapter_count|->\t<title>\t<author>
//! ```
//!
//! - Numeric fields are plain decimal. `-` encodes `None` for the
//!   three optional numbers; `local_latest` is always present.
//! - `title` / `author` are backslash-escaped: `\\`, `\t`, `\n`,
//!   `\r`. No other escape sequences exist; a line containing an
//!   unknown escape is malformed. An empty `author` field encodes
//!   `None` (so `Some("")` normalises to `None` across a
//!   round-trip); an empty `title` stays an empty title.
//! - Blank lines and lines starting with `#` are ignored on read
//!   (comments are never written).
//! - Malformed lines (wrong field count, unparseable numbers,
//!   empty `book_id`, bad escape, duplicate `book_id`) are skipped
//!   and counted in [`ShelfParse::skipped_lines`] — one corrupt
//!   line must not lose the whole shelf. For duplicates the first
//!   occurrence wins.
//! - A missing header, or a header naming another version
//!   (`FQSHELF/2`, …), yields an empty shelf with
//!   [`ShelfParse::header_ok`] `== false`: unknown formats are
//!   never guessed at. The caller should then start from an empty
//!   shelf (and may keep the old file aside) rather than overwrite
//!   blindly.

use alloc::{format, string::String, vec::Vec};
use core::ops::Range;

/// Version header written as the first line of the TF index file.
pub const SHELF_INDEX_HEADER: &str = "FQSHELF/1";

/// One book on the local shelf. See the module docs for the exact
/// meaning of the chapter counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalBook {
    /// Remote book id (numeric string from the sync service).
    pub book_id: String,
    pub title: String,
    pub author: Option<String>,
    /// Total word count if the service reported one.
    pub word_count: Option<u64>,
    /// Total chapter count as last reported by search/metadata.
    /// This is display metadata; update planning uses
    /// `remote_latest_chapter`, which comes from an actual
    /// directory check and is therefore fresher.
    pub chapter_count: Option<u64>,
    /// Chapters `1..=local_latest_chapter` are on the TF card.
    pub local_latest_chapter: u32,
    /// Chapters the remote directory last reported; `None` =
    /// never checked.
    pub remote_latest_chapter: Option<u32>,
}

impl LocalBook {
    /// A freshly added book: nothing downloaded, remote unchecked.
    pub fn new(book_id: String, title: String) -> Self {
        Self {
            book_id,
            title,
            author: None,
            word_count: None,
            chapter_count: None,
            local_latest_chapter: 0,
            remote_latest_chapter: None,
        }
    }

    /// Chapters still to download, as 0-based directory indices
    /// `[local_latest_chapter, remote_latest_chapter)`.
    ///
    /// `None` when there is nothing to do **or** nothing known:
    /// remote never checked (`remote_latest_chapter == None`),
    /// already up to date, or the remote directory shrank below
    /// what is already local (local chapters are kept — planning
    /// never deletes). Use [`LocalBook::remote_latest_chapter`]
    /// to tell "unchecked" apart from "up to date".
    /// TF 卡本地导入书（id 带 `local-` 前缀）：没有远端
    /// 目录，联网更新/账号同步必须跳过。
    pub fn is_local_import(&self) -> bool {
        crate::local_import::is_local_book_id(&self.book_id)
    }

    pub fn pending_range(&self) -> Option<Range<u32>> {
        if self.is_local_import() {
            return None;
        }
        plan_update(self.local_latest_chapter, self.remote_latest_chapter)
    }

    /// Number of chapters [`LocalBook::pending_range`] would fetch.
    pub fn pending_count(&self) -> u32 {
        self.pending_range().map_or(0, |r| r.end - r.start)
    }

    /// True when the remote was checked and nothing is pending.
    pub fn is_up_to_date(&self) -> bool {
        matches!(self.remote_latest_chapter, Some(remote) if remote <= self.local_latest_chapter)
    }

    /// True when no usable title is known yet. Account-shelf
    /// entries from the sync service carry only
    /// `book_id`/`serial_count`/`genre_type` (2026-12-26
    /// real-service check), so a book merged from there starts
    /// title-less until a directory `book_info` lookup fills it.
    pub fn needs_title(&self) -> bool {
        self.title.trim().is_empty()
    }

    /// Title for display: the real title when known, otherwise
    /// the `book_id` explicitly marked as title-pending, so the
    /// shelf row is still identifiable (and never a blank row
    /// or a bare "（无书名）" that hides which book it is).
    pub fn display_title(&self) -> String {
        if self.needs_title() {
            format!("（书名待补）{}", self.book_id)
        } else {
            self.title.clone()
        }
    }

    /// Fill in metadata that is still missing (title/author/
    /// counts) without clobbering anything already known:
    /// a title the user got from search must not be replaced
    /// by a later directory lookup, and empty/blank candidates
    /// never count as filling. Returns true when something
    /// changed (caller persists the index then).
    pub fn fill_missing_metadata(
        &mut self,
        title: Option<&str>,
        author: Option<&str>,
        word_count: Option<u64>,
        chapter_count: Option<u64>,
    ) -> bool {
        let mut changed = false;
        if self.needs_title() {
            if let Some(title) = title.map(str::trim).filter(|t| !t.is_empty()) {
                self.title = String::from(title);
                changed = true;
            }
        }
        if self.author.as_deref().is_none_or(|a| a.trim().is_empty()) {
            if let Some(author) = author.map(str::trim).filter(|a| !a.is_empty()) {
                self.author = Some(String::from(author));
                changed = true;
            }
        }
        if self.word_count.is_none() && word_count.is_some() {
            self.word_count = word_count;
            changed = true;
        }
        if self.chapter_count.is_none() && chapter_count.is_some() {
            self.chapter_count = chapter_count;
            changed = true;
        }
        changed
    }
}

/// Pure update plan: local count vs remote count → pending
/// 0-based directory index range. See [`LocalBook::pending_range`]
/// for the `None` cases.
pub fn plan_update(
    local_latest_chapter: u32,
    remote_latest_chapter: Option<u32>,
) -> Option<Range<u32>> {
    let remote = remote_latest_chapter?;
    if remote > local_latest_chapter {
        Some(local_latest_chapter..remote)
    } else {
        None
    }
}

/// One book's slice of a shelf-wide update plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdatePlan {
    pub book_id: String,
    /// 0-based directory indices to download, in order.
    pub chapters: Range<u32>,
}

impl UpdatePlan {
    pub fn chapter_count(&self) -> u32 {
        self.chapters.end - self.chapters.start
    }
}

/// Outcome of [`Shelf::add`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfAdd {
    Added,
    /// Same `book_id` already on the shelf; existing entry kept
    /// untouched (download progress is never clobbered by re-adding).
    Duplicate,
    /// Empty `book_id`; nothing stored.
    Invalid,
}

/// The local bookshelf: insertion-ordered, deduplicated by
/// `book_id`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Shelf {
    books: Vec<LocalBook>,
}

impl Shelf {
    pub fn new() -> Self {
        Self { books: Vec::new() }
    }

    pub fn len(&self) -> usize {
        self.books.len()
    }

    pub fn is_empty(&self) -> bool {
        self.books.is_empty()
    }

    pub fn books(&self) -> &[LocalBook] {
        &self.books
    }

    pub fn iter(&self) -> core::slice::Iter<'_, LocalBook> {
        self.books.iter()
    }

    pub fn contains(&self, book_id: &str) -> bool {
        self.get(book_id).is_some()
    }

    pub fn get(&self, book_id: &str) -> Option<&LocalBook> {
        self.books.iter().find(|b| b.book_id == book_id)
    }

    pub fn get_mut(&mut self, book_id: &str) -> Option<&mut LocalBook> {
        self.books.iter_mut().find(|b| b.book_id == book_id)
    }

    /// Add a book, deduplicated by `book_id`. Re-adding an
    /// existing book is a no-op ([`ShelfAdd::Duplicate`]) so a
    /// search-result tap can never reset download progress; use
    /// [`Shelf::get_mut`] to refresh metadata explicitly.
    pub fn add(&mut self, book: LocalBook) -> ShelfAdd {
        if book.book_id.is_empty() {
            return ShelfAdd::Invalid;
        }
        if self.contains(&book.book_id) {
            return ShelfAdd::Duplicate;
        }
        self.books.push(book);
        ShelfAdd::Added
    }

    /// Remove a book, returning it (the caller decides whether to
    /// also delete its chapter files from the TF card).
    pub fn remove(&mut self, book_id: &str) -> Option<LocalBook> {
        let pos = self.books.iter().position(|b| b.book_id == book_id)?;
        Some(self.books.remove(pos))
    }

    /// Record a directory check result. Returns false if the book
    /// is not on the shelf.
    pub fn set_remote_latest(&mut self, book_id: &str, remote_latest_chapter: u32) -> bool {
        match self.get_mut(book_id) {
            Some(book) => {
                book.remote_latest_chapter = Some(remote_latest_chapter);
                true
            }
            None => false,
        }
    }

    /// Fill missing metadata for one book (see
    /// [`LocalBook::fill_missing_metadata`]). Returns true when
    /// the book exists and something changed; the caller then
    /// rewrites the TF index so enriched titles survive reboot
    /// and are not re-fetched on the next sync.
    pub fn fill_missing_metadata(
        &mut self,
        book_id: &str,
        title: Option<&str>,
        author: Option<&str>,
        word_count: Option<u64>,
        chapter_count: Option<u64>,
    ) -> bool {
        match self.get_mut(book_id) {
            Some(book) => book.fill_missing_metadata(title, author, word_count, chapter_count),
            None => false,
        }
    }

    /// Advance the local count after chapters were persisted.
    /// Monotonic: a smaller value never moves the count backwards
    /// (a stale writer must not un-download chapters). Returns
    /// false if the book is not on the shelf.
    pub fn mark_downloaded(&mut self, book_id: &str, local_latest_chapter: u32) -> bool {
        match self.get_mut(book_id) {
            Some(book) => {
                if local_latest_chapter > book.local_latest_chapter {
                    book.local_latest_chapter = local_latest_chapter;
                }
                true
            }
            None => false,
        }
    }

    /// Shelf-wide update plan: one entry per book with pending
    /// chapters, in shelf order. Books never checked remotely are
    /// excluded — checking them is the sync layer's first step,
    /// after which this plan can be recomputed.
    pub fn update_plans(&self) -> Vec<UpdatePlan> {
        self.books
            .iter()
            .filter_map(|book| {
                book.pending_range().map(|chapters| UpdatePlan {
                    book_id: book.book_id.clone(),
                    chapters,
                })
            })
            .collect()
    }

    /// Total pending chapters across the shelf.
    pub fn total_pending_chapters(&self) -> u32 {
        self.books.iter().map(LocalBook::pending_count).sum()
    }

    /// Serialise to the TF index format (see module docs).
    pub fn to_index_string(&self) -> String {
        let mut out = String::from(SHELF_INDEX_HEADER);
        out.push('\n');
        for book in &self.books {
            out.push_str(&escape_field(&book.book_id));
            out.push('\t');
            out.push_str(&format!("{}", book.local_latest_chapter));
            out.push('\t');
            out.push_str(&opt_num(book.remote_latest_chapter.map(u64::from)));
            out.push('\t');
            out.push_str(&opt_num(book.word_count));
            out.push('\t');
            out.push_str(&opt_num(book.chapter_count));
            out.push('\t');
            out.push_str(&escape_field(&book.title));
            out.push('\t');
            if let Some(author) = &book.author {
                out.push_str(&escape_field(author));
            }
            out.push('\n');
        }
        out
    }

    /// Parse the TF index format, tolerating bad lines (see
    /// module docs). Never panics on corrupt input.
    pub fn parse_index(text: &str) -> ShelfParse {
        let mut lines = text.lines();
        // First non-blank, non-comment line must be the header.
        let header_ok = loop {
            match lines.next() {
                None => break false,
                Some(line) => {
                    let line = line.trim_end_matches('\r');
                    if line.is_empty() || line.starts_with('#') {
                        continue;
                    }
                    break line == SHELF_INDEX_HEADER;
                }
            }
        };
        if !header_ok {
            return ShelfParse {
                shelf: Shelf::new(),
                skipped_lines: 0,
                header_ok: false,
            };
        }
        let mut shelf = Shelf::new();
        let mut skipped_lines = 0usize;
        for line in lines {
            let line = line.trim_end_matches('\r');
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            match parse_book_line(line) {
                Some(book) => {
                    if shelf.add(book) != ShelfAdd::Added {
                        // Duplicate (or empty id, already excluded
                        // by parse_book_line): first wins.
                        skipped_lines += 1;
                    }
                }
                None => skipped_lines += 1,
            }
        }
        ShelfParse {
            shelf,
            skipped_lines,
            header_ok: true,
        }
    }

    /// Convenience wrapper over [`Shelf::parse_index`] when the
    /// caller does not need the diagnostics.
    pub fn from_index_str(text: &str) -> Shelf {
        Self::parse_index(text).shelf
    }
}

/// Result of [`Shelf::parse_index`]: the recovered shelf plus how
/// much of the file had to be thrown away.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShelfParse {
    pub shelf: Shelf,
    /// Malformed or duplicate book lines skipped (blank/comment
    /// lines do not count).
    pub skipped_lines: usize,
    /// False when the version header was missing or named another
    /// version; `shelf` is then empty and nothing was parsed.
    pub header_ok: bool,
}

fn opt_num(value: Option<u64>) -> String {
    match value {
        Some(n) => format!("{n}"),
        None => String::from("-"),
    }
}

fn escape_field(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(c),
        }
    }
    out
}

/// Inverse of [`escape_field`]; `None` on an unknown escape or a
/// trailing backslash (malformed line).
fn unescape_field(raw: &str) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            '\\' => out.push('\\'),
            't' => out.push('\t'),
            'n' => out.push('\n'),
            'r' => out.push('\r'),
            _ => return None,
        }
    }
    Some(out)
}

fn parse_opt_u64(raw: &str) -> Option<Option<u64>> {
    if raw == "-" {
        Some(None)
    } else {
        raw.parse::<u64>().ok().map(Some)
    }
}

fn parse_book_line(line: &str) -> Option<LocalBook> {
    let fields: Vec<&str> = line.split('\t').collect();
    if fields.len() != 7 {
        return None;
    }
    let book_id = unescape_field(fields[0])?;
    if book_id.is_empty() {
        return None;
    }
    let local_latest_chapter = fields[1].parse::<u32>().ok()?;
    let remote_latest_chapter = match parse_opt_u64(fields[2])? {
        Some(n) => Some(u32::try_from(n).ok()?),
        None => None,
    };
    let word_count = parse_opt_u64(fields[3])?;
    let chapter_count = parse_opt_u64(fields[4])?;
    let title = unescape_field(fields[5])?;
    let author_raw = unescape_field(fields[6])?;
    let author = if author_raw.is_empty() {
        None
    } else {
        Some(author_raw)
    };
    Some(LocalBook {
        book_id,
        title,
        author,
        word_count,
        chapter_count,
        local_latest_chapter,
        remote_latest_chapter,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn book(id: &str, local: u32, remote: Option<u32>) -> LocalBook {
        LocalBook {
            book_id: String::from(id),
            title: format!("书{id}"),
            author: Some(String::from("作者")),
            word_count: Some(123_456),
            chapter_count: remote.map(u64::from),
            local_latest_chapter: local,
            remote_latest_chapter: remote,
        }
    }

    #[test]
    fn add_dedups_and_remove_returns_book() {
        let mut shelf = Shelf::new();
        assert_eq!(shelf.add(book("111", 5, Some(10))), ShelfAdd::Added);
        // Re-adding must not clobber download progress.
        assert_eq!(shelf.add(book("111", 0, None)), ShelfAdd::Duplicate);
        assert_eq!(shelf.get("111").unwrap().local_latest_chapter, 5);
        assert_eq!(shelf.add(book("", 0, None)), ShelfAdd::Invalid);
        assert_eq!(shelf.len(), 1);
        assert!(shelf.contains("111"));
        let removed = shelf.remove("111").unwrap();
        assert_eq!(removed.local_latest_chapter, 5);
        assert!(shelf.is_empty());
        assert!(shelf.remove("111").is_none());
    }

    #[test]
    fn plan_update_boundaries() {
        // Never checked: unknown, not "everything".
        assert_eq!(plan_update(0, None), None);
        assert_eq!(plan_update(10, None), None);
        // Fresh book, remote known: download from chapter 1.
        assert_eq!(plan_update(0, Some(3)), Some(0..3));
        // Partial: only the tail.
        assert_eq!(plan_update(7, Some(10)), Some(7..10));
        // Up to date, empty remote, remote shrank: nothing, and
        // local chapters are never planned away.
        assert_eq!(plan_update(10, Some(10)), None);
        assert_eq!(plan_update(0, Some(0)), None);
        assert_eq!(plan_update(10, Some(4)), None);
        // One new chapter.
        assert_eq!(plan_update(10, Some(11)), Some(10..11));
    }

    #[test]
    fn shelf_update_plans_skip_unchecked_and_current() {
        let mut shelf = Shelf::new();
        shelf.add(book("1", 0, Some(3)));
        shelf.add(book("2", 5, Some(5)));
        shelf.add(book("3", 0, None));
        shelf.add(book("4", 8, Some(20)));
        let plans = shelf.update_plans();
        assert_eq!(
            plans,
            vec![
                UpdatePlan {
                    book_id: String::from("1"),
                    chapters: 0..3
                },
                UpdatePlan {
                    book_id: String::from("4"),
                    chapters: 8..20
                },
            ]
        );
        assert_eq!(plans[1].chapter_count(), 12);
        assert_eq!(shelf.total_pending_chapters(), 15);
        assert!(shelf.get("2").unwrap().is_up_to_date());
        assert!(!shelf.get("3").unwrap().is_up_to_date());
    }

    #[test]
    fn mark_downloaded_is_monotonic() {
        let mut shelf = Shelf::new();
        shelf.add(book("1", 5, Some(10)));
        assert!(shelf.mark_downloaded("1", 3));
        assert_eq!(shelf.get("1").unwrap().local_latest_chapter, 5);
        assert!(shelf.mark_downloaded("1", 9));
        assert_eq!(shelf.get("1").unwrap().local_latest_chapter, 9);
        assert!(!shelf.mark_downloaded("nope", 1));
        assert!(shelf.set_remote_latest("1", 12));
        assert_eq!(shelf.get("1").unwrap().pending_range(), Some(9..12));
        assert!(!shelf.set_remote_latest("nope", 1));
    }

    #[test]
    fn index_round_trip_with_escapes_and_nones() {
        let mut shelf = Shelf::new();
        let mut tricky = book("111", 7, Some(10));
        tricky.title = String::from("标题\t带\\反斜杠\n换行");
        tricky.author = None;
        tricky.word_count = None;
        shelf.add(tricky);
        let mut plain = LocalBook::new(String::from("222"), String::new());
        plain.author = Some(String::from("佚名"));
        shelf.add(plain);

        let text = shelf.to_index_string();
        assert!(text.starts_with("FQSHELF/1\n"));
        let parsed = Shelf::parse_index(&text);
        assert!(parsed.header_ok);
        assert_eq!(parsed.skipped_lines, 0);
        assert_eq!(parsed.shelf, shelf);
    }

    #[test]
    fn index_skips_bad_lines_and_keeps_good_ones() {
        let text = "FQSHELF/1\n\
                    # comment\n\
                    \n\
                    111\t7\t10\t123\t10\t书一\t作者甲\n\
                    garbage line without tabs\n\
                    222\tnotanumber\t-\t-\t-\t书二\t\n\
                    333\t0\t-\t-\t-\t书三\t作者丙\textra-field\n\
                    111\t99\t99\t-\t-\t重复\t作者丁\n\
                    444\t1\t2\t-\t-\t坏\\x转义\t作者戊\n\
                    \t1\t2\t-\t-\t无id\t作者己\n\
                    555\t2\t-\t-\t-\t书五\t\n";
        let parsed = Shelf::parse_index(text);
        assert!(parsed.header_ok);
        // garbage, bad number, extra field, duplicate, bad escape,
        // empty id = 6 skipped; comment/blank do not count.
        assert_eq!(parsed.skipped_lines, 6);
        assert_eq!(parsed.shelf.len(), 2);
        // First duplicate wins.
        assert_eq!(parsed.shelf.get("111").unwrap().local_latest_chapter, 7);
        assert_eq!(parsed.shelf.get("555").unwrap().author, None);
        assert_eq!(parsed.shelf.get("555").unwrap().remote_latest_chapter, None);
    }

    #[test]
    fn index_rejects_unknown_or_missing_header() {
        for text in [
            "",
            "111\t0\t-\t-\t-\t书\t作者\n",
            "FQSHELF/2\n111\t0\t-\t-\t-\t书\t作者\n",
            "FQSHELF/1x\n111\t0\t-\t-\t-\t书\t作者\n",
        ] {
            let parsed = Shelf::parse_index(text);
            assert!(!parsed.header_ok, "input: {text:?}");
            assert!(parsed.shelf.is_empty());
        }
        // CRLF and a leading comment are fine.
        let parsed = Shelf::parse_index("# note\r\nFQSHELF/1\r\n111\t0\t-\t-\t-\t书\t\r\n");
        assert!(parsed.header_ok);
        assert_eq!(parsed.shelf.len(), 1);
    }

    #[test]
    fn missing_title_falls_back_to_marked_book_id() {
        let mut book = LocalBook::new(String::from("7123456789012345678"), String::new());
        assert!(book.needs_title());
        assert_eq!(book.display_title(), "（书名待补）7123456789012345678");
        // Whitespace-only is still missing, not a title.
        book.title = String::from("  ");
        assert!(book.needs_title());
        book.title = String::from("剑来");
        assert!(!book.needs_title());
        assert_eq!(book.display_title(), "剑来");
    }

    #[test]
    fn fill_missing_metadata_never_clobbers_known_values() {
        let mut shelf = Shelf::new();
        shelf.add(LocalBook::new(String::from("111"), String::new()));
        // Directory book_info fills title/author/counts once…
        assert!(shelf.fill_missing_metadata(
            "111",
            Some(" 剑来 "),
            Some("烽火戏诸侯"),
            Some(9_000_000),
            Some(1200),
        ));
        let book = shelf.get("111").unwrap();
        assert_eq!(book.title, "剑来");
        assert_eq!(book.author.as_deref(), Some("烽火戏诸侯"));
        assert_eq!(book.chapter_count, Some(1200));
        // …and a later lookup cannot replace known values or
        // blank them out.
        assert!(!shelf.fill_missing_metadata("111", Some("别的名字"), Some(""), None, Some(9)));
        assert_eq!(shelf.get("111").unwrap().title, "剑来");
        assert_eq!(shelf.get("111").unwrap().chapter_count, Some(1200));
        // Unknown book: no-op, no panic.
        assert!(!shelf.fill_missing_metadata("nope", Some("x"), None, None, None));
        // Enriched title persists through the TF index format.
        let parsed = Shelf::parse_index(&shelf.to_index_string());
        assert_eq!(parsed.shelf.get("111").unwrap().title, "剑来");
        assert_eq!(
            parsed.shelf.get("111").unwrap().author.as_deref(),
            Some("烽火戏诸侯")
        );
    }

    #[test]
    fn batch_end_index_power_loss_recovers_by_redownload() {
        // 索引批末写恢复路径：整轮下载 100 章期间索引
        // 未落盘时断电，磁盘索引仍是旧 local_latest；
        // 重启后书还在、待下载范围回到整批，重下覆盖
        // 已落盘章节文件即可，不丢书、不跳章。
        let mut shelf = Shelf::new();
        shelf.add(book("111", 5, Some(105)));
        let on_disk = shelf.to_index_string();
        for chapter in 6..=105 {
            assert!(shelf.mark_downloaded("111", chapter));
        }
        assert_eq!(shelf.get("111").unwrap().local_latest_chapter, 105);
        // 断电：RAM 推进丢失，只剩旧索引。
        let mut recovered = Shelf::parse_index(&on_disk).shelf;
        let book = recovered.get("111").unwrap();
        assert_eq!(book.local_latest_chapter, 5);
        assert_eq!(book.pending_range(), Some(5..105));
        // 重下整批后与断电前一致，批末写一次即持久化。
        for chapter in 6..=105 {
            assert!(recovered.mark_downloaded("111", chapter));
        }
        assert_eq!(recovered, shelf);
    }

    #[test]
    fn empty_shelf_round_trips() {
        let shelf = Shelf::new();
        assert_eq!(shelf.to_index_string(), "FQSHELF/1\n");
        assert_eq!(Shelf::from_index_str("FQSHELF/1\n"), shelf);
    }
}
