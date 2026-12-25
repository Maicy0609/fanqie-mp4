//! `sync-client` — 设备端同步客户端的纯逻辑层。
//!
//! 对接对象是用户自托管的 `fanqie-api-collection` HTTP 服务
//! （跑在用户自己的设备上，持有番茄账号 Cookie）。本设备只做
//! 客户端：手动触发时同步书架与阅读进度、按需拉目录与章节
//! 正文；**设备端不保存任何番茄账号凭证**，只保存自托管服务
//! 的地址与 Bearer token。
//!
//! # 为什么是重写而不是移植服务端代码
//!
//! `fanqie-api-collection` 的 Rust 代码面向桌面/服务器生态
//! （tokio 异步运行时等），无法直接编译到 ESP32-S3 的
//! esp-idf 目标上。因此本 crate 按其 API 文档
//! （`docs/API.md`、`docs/ACCOUNT-WRITE-API.md`）声明的接口
//! 契约在设备端从零新写：只对接口形状，不搬运服务端实现。
//!
//! # 分工（同步阻塞，无运行时）
//!
//! - 本 crate：请求构造（[`SyncConfig`] 的 `*_request` 方法，
//!   含小说搜索 `search_request`，只取小说 tab）、
//!   serde 响应解析、进度冲突策略（[`resolve_progress`]）、
//!   离线缓存（[`OfflineCache`]）、手动同步状态机
//!   （[`SyncFlow`]：拉书架→缺书名逐本查目录 `book_info`
//!   补齐（节流、失败跳过不阻塞）→进度判定回传；补齐结果
//!   经 [`merge_shelf_into_local`] 并入本地书架索引持久化）、
//!   本地书架一键更新状态机
//!   （[`UpdateFlow`]：逐本检测→分批下载新章节
//!   （每批 [`CHAPTER_BATCH_SIZE`] 章走 chapters/batch，
//!   整批失败/缺章回退单章接口）、失败保留可重试；
//!   普通更新每本单次最多 [`MAX_CHAPTERS_PER_UPDATE`]
//!   章，用户手动强制下载全部才不受上限）。
//!   无网络、无时钟、无 async 运行时依赖，
//!   host 上可用 mock 响应完整单测。
//! - 固件层：用 esp-idf-svc 的**阻塞** HTTP 客户端逐个执行
//!   状态机产出的 [`HttpRequest`]，把状态码与响应体喂回
//!   状态机；Wi-Fi 连接、NVS 存取、1 秒账号操作 pacing 的
//!   实际等待都在固件层。
//! - sim：用同一状态机 + mock 数据渲染同步状态屏。
//!
//! # 省电口径：只手动同步
//!
//! 构造、进屏、阅读都不联网。只有用户在同步屏手动点
//! 「开始同步」才发请求；同步结束（成功/失败/取消）后固件
//! 关射频。没有后台轮询、没有自动重试——失败就停在失败态
//! 等用户决定，与 Wi-Fi 不自动扫描同一口径。
//!
//! # 接口契约来源与未验证项
//!
//! 路径、鉴权、信封形状以 fanqie-api-collection master 的
//! `docs/API.md` 与 `docs/ACCOUNT-WRITE-API.md` 为准，清单见
//! 本仓 `docs/sync-protocol.md`。其中 library 的 `payload`
//! 内层（上游书架/进度行形状）与 chapters/batch 的响应
//! 容器形状文档未逐字段声明，解析层因此做容错提取
//! （多容器、多字段名、字符串/数字双形态），
//! **未经真实服务联调验证**；联调后应收紧并更新文档。

#![no_std]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

mod api;
mod cache;
mod flow;
mod progress;

pub use api::{
    merge_shelf_into_local, parse_chapter, parse_chapters_batch, parse_directory,
    parse_directory_info, parse_progress_list, parse_progress_update_ack, parse_search,
    parse_shelf, token_keyboard, validate_search_query, validate_token, BookInfo, ChapterContent,
    ChapterMeta, ConfigError, DirectoryInfo, HttpMethod, HttpRequest, ProgressUpdate, SearchHit,
    ShelfBook, ShelfMergeStats, SyncConfig, SyncError, TokenError, ACCOUNT_PACING_MS,
    CHAPTER_BATCH_SIZE, MAX_SEARCH_QUERY_CHARS, MAX_TOKEN_CHARS, REQUEST_PACING_MS,
    SEARCH_TAB_NOVEL,
};
pub use cache::{CachedChapter, OfflineCache, DEFAULT_CHAPTER_CACHE_BYTES};
pub use flow::{
    sync_back_button_rect, sync_button_rect, sync_status_banner_rect, BookUpdateResult, SyncAction,
    SyncFlow, SyncStage, SyncState, SyncSummary, UpdateAction, UpdateEvent, UpdateFlow,
    UpdatePhase, UpdateState, UpdateStep, UpdateSummary, MAX_CHAPTERS_PER_UPDATE,
    SYNC_BUTTON_COUNT,
};
pub use progress::{resolve_progress, ConflictDecision, LocalProgress, RemoteProgress};
