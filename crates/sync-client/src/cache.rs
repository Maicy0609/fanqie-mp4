//! 离线缓存：书架、目录、章节正文与本地进度。
//!
//! 阅读器大部分时间离线：同步时把书架/进度拉下来、阅读时
//! 把拉过的章节正文留住，下次没网也能接着看。缓存是纯
//! 数据结构（serde 可序列化），落盘位置（TF 卡/NVS）与
//! 时机由固件层决定，本层只管容量与淘汰策略。
//!
//! 淘汰策略：章节正文按字节预算 LRU（最近读/拉的保留），
//! 默认预算 [`DEFAULT_CHAPTER_CACHE_BYTES`]。书架/目录/
//! 进度体积小，不淘汰。单章超过整个预算时不缓存（避免
//! 一章挤掉全部），阅读照常、只是下次要重新拉。

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

use serde::{Deserialize, Serialize};

use crate::api::{ChapterContent, ChapterMeta, ShelfBook};
use crate::progress::LocalProgress;

/// 章节正文缓存默认预算（字节，按段落 UTF-8 字节计）。
/// 2 MiB 约可存数百章纯文本，TF 卡/PSRAM 都放得下；
/// 固件可按存储介质调小。
pub const DEFAULT_CHAPTER_CACHE_BYTES: usize = 2 * 1024 * 1024;

/// 缓存中的一章（正文 + 最近使用序号，LRU 用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CachedChapter {
    pub content: ChapterContent,
    /// 单调递增的使用序号，越大越新。
    pub last_used: u64,
}

impl CachedChapter {
    fn byte_len(&self) -> usize {
        self.content
            .paragraphs
            .iter()
            .map(|p| p.len())
            .sum::<usize>()
            + self.content.title.len()
    }
}

/// 离线缓存整体。`BTreeMap` 保证序列化顺序稳定（落盘
/// diff 可读、测试可比对）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfflineCache {
    pub shelf: Vec<ShelfBook>,
    /// book_id → 目录。
    pub directories: BTreeMap<String, Vec<ChapterMeta>>,
    /// (book_id, item_id) 复合键 `"book:item"` → 章节。
    /// 用字符串键而不是元组：JSON 对象键必须是字符串。
    pub chapters: BTreeMap<String, CachedChapter>,
    /// book_id → 本地进度。
    pub progress: BTreeMap<String, LocalProgress>,
    /// 章节正文字节预算。
    pub chapter_budget_bytes: usize,
    /// LRU 使用序号计数器。
    pub use_counter: u64,
}

impl Default for OfflineCache {
    fn default() -> Self {
        Self::new(DEFAULT_CHAPTER_CACHE_BYTES)
    }
}

fn chapter_key(book_id: &str, item_id: &str) -> String {
    alloc::format!("{book_id}:{item_id}")
}

impl OfflineCache {
    pub fn new(chapter_budget_bytes: usize) -> Self {
        Self {
            shelf: Vec::new(),
            directories: BTreeMap::new(),
            chapters: BTreeMap::new(),
            progress: BTreeMap::new(),
            chapter_budget_bytes,
            use_counter: 0,
        }
    }

    /// 当前缓存章节正文总字节。
    pub fn cached_chapter_bytes(&self) -> usize {
        self.chapters.values().map(CachedChapter::byte_len).sum()
    }

    /// 存一章正文并按预算淘汰最久未用的。返回是否真的
    /// 缓存了（单章超预算返回 false 且不淘汰别人）。
    pub fn put_chapter(&mut self, content: ChapterContent) -> bool {
        let key = chapter_key(&content.book_id, &content.item_id);
        self.use_counter += 1;
        let entry = CachedChapter {
            content,
            last_used: self.use_counter,
        };
        if entry.byte_len() > self.chapter_budget_bytes {
            return false;
        }
        self.chapters.insert(key.clone(), entry);
        while self.cached_chapter_bytes() > self.chapter_budget_bytes {
            // 淘汰 last_used 最小者；刚存的这章序号最大，
            // 不会被自己挤掉（单章已保证不超预算）。
            let victim = self
                .chapters
                .iter()
                .min_by_key(|(_, c)| c.last_used)
                .map(|(k, _)| k.clone());
            match victim {
                Some(victim) if victim != key => {
                    self.chapters.remove(&victim);
                }
                _ => break,
            }
        }
        true
    }

    /// 取一章正文（命中则刷新 LRU 序号）。
    pub fn get_chapter(&mut self, book_id: &str, item_id: &str) -> Option<&ChapterContent> {
        let key = chapter_key(book_id, item_id);
        if self.chapters.contains_key(&key) {
            self.use_counter += 1;
            let counter = self.use_counter;
            if let Some(entry) = self.chapters.get_mut(&key) {
                entry.last_used = counter;
            }
        }
        self.chapters.get(&key).map(|c| &c.content)
    }

    pub fn has_chapter(&self, book_id: &str, item_id: &str) -> bool {
        self.chapters.contains_key(&chapter_key(book_id, item_id))
    }

    /// 记录本地阅读位置并标 dirty（等下次手动同步回传）。
    /// 这是阅读行为的唯一入口：翻章/翻页都走这里，
    /// dirty 语义才不会漏标。
    pub fn record_reading(
        &mut self,
        book_id: &str,
        item_id: &str,
        chapter_index: u32,
        char_offset: u32,
        now_secs: u64,
    ) {
        let entry = self
            .progress
            .entry(String::from(book_id))
            .or_insert_with(|| {
                LocalProgress::new(String::from(book_id), String::from(item_id), chapter_index)
            });
        entry.item_id = String::from(item_id);
        entry.chapter_index = chapter_index;
        entry.char_offset = char_offset;
        entry.updated_at_secs = now_secs;
        entry.dirty = true;
    }

    /// 待回传的本地进度（dirty 的书），同步状态机用。
    pub fn dirty_progress(&self) -> Vec<LocalProgress> {
        self.progress
            .values()
            .filter(|p| p.dirty)
            .cloned()
            .collect()
    }

    /// 预取计划：从当前章起往后 `count` 章里还没缓存的
    /// item_id（手动同步/联网阅读时顺手拉，离线续读不断章）。
    /// 只给计划不发请求——发不发、何时发由固件/用户决定，
    /// 不自动联网的口径不破。
    pub fn prefetch_plan(&self, book_id: &str, from_index: u32, count: usize) -> Vec<String> {
        let Some(directory) = self.directories.get(book_id) else {
            return Vec::new();
        };
        directory
            .iter()
            .filter(|c| c.index >= from_index && !self.has_chapter(book_id, &c.item_id))
            .take(count)
            .map(|c| c.item_id.clone())
            .collect()
    }

    /// 序列化为 JSON（固件落盘用）。
    pub fn to_json(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    /// 从 JSON 恢复；损坏数据返回 None，调用方回退空缓存
    /// 重新同步，不要 panic 让阅读器开不了机。
    pub fn from_json(bytes: &[u8]) -> Option<Self> {
        serde_json::from_slice(bytes).ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn chapter(book: &str, item: &str, text: &str) -> ChapterContent {
        ChapterContent {
            book_id: book.into(),
            item_id: item.into(),
            title: String::new(),
            paragraphs: vec![text.into()],
        }
    }

    #[test]
    fn lru_eviction_keeps_recently_read() {
        // 预算 10 字节：每章 6 字节，只能留一章。
        let mut cache = OfflineCache::new(10);
        assert!(cache.put_chapter(chapter("1", "a", "123456")));
        assert!(cache.put_chapter(chapter("1", "b", "123456")));
        assert!(!cache.has_chapter("1", "a"));
        assert!(cache.has_chapter("1", "b"));
        // 读 b 刷新后存 c，淘汰的还是最旧的 b？b 刚读过，
        // 序号比 c 旧但比不存在的 a 新——两章共存超预算，
        // 淘汰序号最小的 b，留 c。
        assert!(cache.get_chapter("1", "b").is_some());
        assert!(cache.put_chapter(chapter("1", "c", "123456")));
        assert!(cache.has_chapter("1", "c"));
        assert_eq!(cache.chapters.len(), 1);
    }

    #[test]
    fn oversized_chapter_is_not_cached_and_evicts_nobody() {
        let mut cache = OfflineCache::new(10);
        assert!(cache.put_chapter(chapter("1", "a", "12345")));
        assert!(!cache.put_chapter(chapter("1", "big", "12345678901")));
        assert!(cache.has_chapter("1", "a"));
    }

    #[test]
    fn record_reading_marks_dirty_and_preserves_passthrough() {
        let mut cache = OfflineCache::default();
        cache.record_reading("111", "9001", 3, 120, 1000);
        let dirty = cache.dirty_progress();
        assert_eq!(dirty.len(), 1);
        assert_eq!(dirty[0].char_offset, 120);
        // 模拟同步采用服务端原值后继续读：原值不能丢。
        cache.progress.get_mut("111").unwrap().read_progress = Some(42);
        cache.progress.get_mut("111").unwrap().dirty = false;
        cache.record_reading("111", "9002", 4, 0, 2000);
        let p = &cache.progress["111"];
        assert!(p.dirty);
        assert_eq!(p.read_progress, Some(42));
    }

    #[test]
    fn prefetch_plan_skips_cached() {
        let mut cache = OfflineCache::default();
        cache.directories.insert(
            "111".into(),
            (0..5)
                .map(|i| ChapterMeta {
                    item_id: alloc::format!("900{i}"),
                    title: String::new(),
                    index: i,
                })
                .collect(),
        );
        cache.put_chapter(chapter("111", "9001", "x"));
        assert_eq!(
            cache.prefetch_plan("111", 0, 3),
            vec!["9000", "9002", "9003"]
        );
        assert!(cache.prefetch_plan("nope", 0, 3).is_empty());
    }

    #[test]
    fn json_round_trip_and_corrupt_fallback() {
        let mut cache = OfflineCache::default();
        cache.shelf.push(ShelfBook {
            book_id: "111".into(),
            title: "书一".into(),
            author: String::new(),
            chapter_count: Some(12),
            genre_type: Some(1),
        });
        cache.record_reading("111", "9001", 3, 10, 5);
        let restored = OfflineCache::from_json(&cache.to_json()).unwrap();
        assert_eq!(restored, cache);
        assert!(OfflineCache::from_json(b"{not json").is_none());
    }
}
