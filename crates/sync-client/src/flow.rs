//! 手动同步状态机 + 同步屏几何。
//!
//! # 流程（串行，账号操作遵守 pacing）
//!
//! ```text
//! Idle --start()--> FetchingShelf --ok--> FetchingProgress
//!        --ok--> 冲突判定 --有待回传--> PushingProgress(逐本)
//!        --全部完成--> Done(summary)
//! 任一步失败 --> Failed(stage, message)（停住，不自动重试）
//! 任一步 cancel() --> Idle（已拉到的数据保留在结果里）
//! ```
//!
//! 状态机只产出 [`SyncAction::Http`] 给固件阻塞执行，响应
//! 经 [`SyncFlow::on_response`] 喂回。**不自动联网**：
//! 构造与进屏都不发请求，只有用户手动 `start()` 才开始；
//! 失败不重试、成功不轮询，射频开关归固件（同步结束关）。
//!
//! 判定结果（采用服务端/待回传清单）随 Done 一起交给
//! 调用方落缓存：状态机不直接改 [`OfflineCache`]，避免
//! 同步中途失败把缓存改一半。书架同理，成功才整体替换。
//!
//! # 一键更新（[`UpdateFlow`]）
//!
//! 本地书架「一键更新」是另一台独立状态机：逐本查目录
//! （检测远程章数）→ 逐章下载本地缺失的尾部章节 → 下一本。
//! 同样手动触发、串行阻塞、失败停住不自动重试；失败/取消
//! 保留已完成进度，[`UpdateFlow::retry`] 从失败的那一步
//! 续跑，已下载章节不重下。每章下载完成即以
//! [`UpdateAction::ChapterReady`] 交给调用方落 TF 卡，
//! 进度事件（哪本书/第几章/共几章）走 [`UpdateEvent`]。

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use reader_core::num_input::Rect;

use reader_core::shelf::LocalBook;

use crate::api::{
    parse_chapter, parse_directory, parse_progress_list, parse_progress_update_ack, parse_shelf,
    valid_id, ChapterContent, ChapterMeta, HttpRequest, ProgressUpdate, ShelfBook, SyncConfig,
    SyncError,
};
use crate::progress::{resolve_progress, ConflictDecision, LocalProgress, RemoteProgress};

/// 同步屏按钮数：开始同步 / 服务器地址 / 同步 Token / 返回。
pub const SYNC_BUTTON_COUNT: usize = 4;

/// 同步状态横幅区域（大横幅一眼可见状态，docs/ui.md 口径：
/// 关键状态放大、不堆小字）。
pub fn sync_status_banner_rect() -> Rect {
    Rect::new(8, 38, 304, 96)
}

/// 同步屏纵向大按钮：第 `index` 个（0 开始同步、1 服务器
/// 地址、2 同步 Token、3 返回），高 56px、间距 8px，
/// 与 Wi-Fi 连接状态屏同一几何口径。
pub fn sync_button_rect(index: usize) -> Rect {
    Rect::new(8, 150 + index as u16 * 64, 304, 56)
}

/// 返回按钮（第 3 个）区域，命中判定用。
pub fn sync_back_button_rect() -> Rect {
    sync_button_rect(3)
}

/// 同步进行到哪一步（失败定位与状态文案用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStage {
    Shelf,
    ProgressList,
    ProgressPush,
}

impl SyncStage {
    pub fn label(&self) -> &'static str {
        match self {
            SyncStage::Shelf => "拉取书架",
            SyncStage::ProgressList => "拉取阅读进度",
            SyncStage::ProgressPush => "回传阅读进度",
        }
    }
}

/// 一次同步的结果汇总（Done 时交给调用方落缓存）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SyncSummary {
    /// 拉到的书架（整体替换缓存书架）。
    pub shelf: Vec<ShelfBook>,
    /// 采用服务端进度的书（写入缓存进度、dirty 清除）。
    pub adopted: Vec<LocalProgress>,
    /// 已成功回传的 book_id（缓存里清 dirty）。
    pub pushed_book_ids: Vec<String>,
    /// 两边一致、无需动作的书数。
    pub in_sync: usize,
}

impl SyncSummary {
    /// 状态横幅文案（一眼看懂，不堆数字细节）。
    pub fn message(&self) -> String {
        format!(
            "同步完成：书架 {} 本，采用服务端进度 {} 本，回传 {} 本",
            self.shelf.len(),
            self.adopted.len(),
            self.pushed_book_ids.len()
        )
    }
}

/// 状态机状态（UI 按此画横幅与按钮可用性）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncState {
    /// 未同步/已取消，可点开始。
    Idle,
    /// 进行中（stage 表示当前步）。
    Running { stage: SyncStage },
    /// 成功完成，带汇总。
    Done(SyncSummary),
    /// 失败停住（不自动重试），带失败步与用户文案。
    Failed { stage: SyncStage, message: String },
}

impl SyncState {
    /// 状态横幅文案。
    pub fn message(&self) -> String {
        match self {
            SyncState::Idle => String::from("未同步。点「开始同步」联网同步书架与进度"),
            SyncState::Running { stage } => format!("同步中：{}…", stage.label()),
            SyncState::Done(summary) => summary.message(),
            SyncState::Failed { stage, message } => {
                format!("同步失败（{}）：{}", stage.label(), message)
            }
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, SyncState::Running { .. })
    }
}

/// 状态机产出的动作，固件逐个执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncAction {
    /// 阻塞执行这个 HTTP 请求，响应喂回 `on_response`；
    /// 传输失败喂 `on_transport_error`。account 请求之间
    /// 固件须至少间隔 `ACCOUNT_PACING_MS`（服务端 429 口径）。
    Http(HttpRequest),
}

/// 手动同步状态机。持有配置与本地进度快照（start 时传入，
/// 同步期间阅读进度变化不进本次判定，下次同步再说）。
pub struct SyncFlow {
    config: Option<SyncConfig>,
    state: SyncState,
    /// start 时的本地进度快照（book_id → 进度）。
    local: BTreeMap<String, LocalProgress>,
    /// 已拉到的书架（进度步失败时不丢，Done 才交付）。
    shelf: Vec<ShelfBook>,
    /// 待回传队列（判定后逐本发，串行）。
    push_queue: Vec<ProgressUpdate>,
    /// 进行中的汇总（adopted/pushed 累积）。
    summary: SyncSummary,
}

impl Default for SyncFlow {
    fn default() -> Self {
        Self::new(None)
    }
}

impl SyncFlow {
    pub fn new(config: Option<SyncConfig>) -> Self {
        Self {
            config,
            state: SyncState::Idle,
            local: BTreeMap::new(),
            shelf: Vec::new(),
            push_queue: Vec::new(),
            summary: SyncSummary::default(),
        }
    }

    pub fn state(&self) -> &SyncState {
        &self.state
    }

    pub fn config(&self) -> Option<&SyncConfig> {
        self.config.as_ref()
    }

    /// 设置/更换配置（地址或 token 改了之后调用）。
    /// 同步进行中拒绝更换，避免请求发一半换目标。
    pub fn set_config(&mut self, config: Option<SyncConfig>) -> bool {
        if self.state.is_running() {
            return false;
        }
        self.config = config;
        true
    }

    /// 用户手动开始同步。无配置时直接进 Failed（提示先
    /// 设置地址/token），不发任何请求。进行中重复调用忽略。
    pub fn start(&mut self, local: Vec<LocalProgress>) -> Vec<SyncAction> {
        if self.state.is_running() {
            return Vec::new();
        }
        let Some(config) = &self.config else {
            self.state = SyncState::Failed {
                stage: SyncStage::Shelf,
                message: String::from("请先设置服务器地址与同步 Token"),
            };
            return Vec::new();
        };
        self.local = local.into_iter().map(|p| (p.book_id.clone(), p)).collect();
        self.shelf = Vec::new();
        self.push_queue = Vec::new();
        self.summary = SyncSummary::default();
        self.state = SyncState::Running {
            stage: SyncStage::Shelf,
        };
        vec![SyncAction::Http(config.shelf_request())]
    }

    /// 取消同步：回 Idle。已发出的请求响应迟到会被
    /// `on_response` 忽略（状态已不在 Running）。
    pub fn cancel(&mut self) {
        if self.state.is_running() {
            self.state = SyncState::Idle;
            self.push_queue.clear();
        }
    }

    /// 固件把 HTTP 响应喂回。返回下一步动作（可能为空：
    /// 已 Done/Failed）。
    pub fn on_response(&mut self, status: u16, body: &[u8]) -> Vec<SyncAction> {
        let SyncState::Running { stage } = self.state else {
            return Vec::new();
        };
        match stage {
            SyncStage::Shelf => match parse_shelf(status, body) {
                Ok(shelf) => {
                    self.shelf = shelf;
                    self.state = SyncState::Running {
                        stage: SyncStage::ProgressList,
                    };
                    match &self.config {
                        Some(config) => vec![SyncAction::Http(config.progress_list_request())],
                        None => self.fail(stage, "配置已丢失"),
                    }
                }
                Err(e) => self.fail(stage, &e.message()),
            },
            SyncStage::ProgressList => match parse_progress_list(status, body) {
                Ok(remote_rows) => self.resolve_and_push(remote_rows),
                Err(e) => self.fail(stage, &e.message()),
            },
            SyncStage::ProgressPush => match parse_progress_update_ack(status, body) {
                Ok(()) => {
                    if let Some(done) = self.push_queue.first() {
                        self.summary.pushed_book_ids.push(done.book_id.clone());
                    }
                    self.push_queue.remove(0);
                    self.next_push_or_done()
                }
                Err(e) => self.fail(stage, &e.message()),
            },
        }
    }

    /// 传输层失败（连不上/超时等，固件已归类成用户文案）。
    pub fn on_transport_error(&mut self, message: String) -> Vec<SyncAction> {
        let SyncState::Running { stage } = self.state else {
            return Vec::new();
        };
        self.fail(stage, &SyncError::Transport(message).message())
    }

    fn fail(&mut self, stage: SyncStage, message: &str) -> Vec<SyncAction> {
        self.state = SyncState::Failed {
            stage,
            message: String::from(message),
        };
        self.push_queue.clear();
        Vec::new()
    }

    /// 进度列表到手：逐本判定，生成采用清单与回传队列。
    /// 判定范围 = 本地有进度 ∪ 服务端有进度行的书；
    /// 书架里两边都没进度的书不产生动作。
    fn resolve_and_push(&mut self, remote_rows: Vec<RemoteProgress>) -> Vec<SyncAction> {
        let remote: BTreeMap<String, RemoteProgress> = remote_rows
            .into_iter()
            .map(|r| (r.book_id.clone(), r))
            .collect();
        let mut book_ids: Vec<String> = self.local.keys().cloned().collect();
        for id in remote.keys() {
            if !self.local.contains_key(id) {
                book_ids.push(id.clone());
            }
        }
        for book_id in book_ids {
            let local = self.local.get(&book_id);
            let remote_row = remote.get(&book_id);
            match resolve_progress(local, remote_row) {
                ConflictDecision::PushLocal => {
                    if let Some(local) = local {
                        self.push_queue.push(ProgressUpdate {
                            book_id: local.book_id.clone(),
                            item_id: local.item_id.clone(),
                            index: local.chapter_index,
                            // 透传原值优先；没有原值时用服务端行
                            // 的（同书判定下 remote 可能存在）。
                            read_progress: local
                                .read_progress
                                .or_else(|| remote_row.and_then(|r| r.read_progress)),
                            genre_type: local
                                .genre_type
                                .or_else(|| remote_row.and_then(|r| r.genre_type)),
                        });
                    }
                }
                ConflictDecision::AdoptRemote => {
                    if let Some(remote_row) = remote_row {
                        self.summary.adopted.push(remote_row.clone().into_local());
                    }
                }
                ConflictDecision::InSync => self.summary.in_sync += 1,
                ConflictDecision::NoProgress => {}
            }
        }
        self.next_push_or_done()
    }

    fn next_push_or_done(&mut self) -> Vec<SyncAction> {
        if let Some(next) = self.push_queue.first() {
            self.state = SyncState::Running {
                stage: SyncStage::ProgressPush,
            };
            match &self.config {
                Some(config) => match config.progress_update_request(next) {
                    Ok(request) => vec![SyncAction::Http(request)],
                    Err(e) => self.fail(SyncStage::ProgressPush, &e.message()),
                },
                None => self.fail(SyncStage::ProgressPush, "配置已丢失"),
            }
        } else {
            self.summary.shelf = core::mem::take(&mut self.shelf);
            self.state = SyncState::Done(core::mem::take(&mut self.summary));
            Vec::new()
        }
    }
}

// ---- 一键更新状态机 ----

/// 一键更新进行到哪一步（失败定位与状态文案用）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdatePhase {
    /// 逐本查目录、检测远程章数。
    Checking,
    /// 逐章下载本地缺失的尾部章节。
    Downloading,
}

impl UpdatePhase {
    pub fn label(&self) -> &'static str {
        match self {
            UpdatePhase::Checking => "检测更新",
            UpdatePhase::Downloading => "下载新章节",
        }
    }
}

/// 一本书在本次一键更新中的结果（汇总与失败保留用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BookUpdateResult {
    pub book_id: String,
    pub title: String,
    /// 开始时本地已有章数（连续计数，见 reader-core shelf）。
    pub local_before: u32,
    /// 目录检测到的远程总章数；None = 还没检测到这本。
    pub remote_latest: Option<u32>,
    /// 本次已下载章节的目录序号（0 起，按下载顺序）。
    /// 失败时已下载的保留在此，retry 不重下。
    pub downloaded_chapters: Vec<u32>,
}

impl BookUpdateResult {
    pub fn downloaded_count(&self) -> usize {
        self.downloaded_chapters.len()
    }
}

/// 一键更新汇总：几本共几章。Done 时是最终结果，
/// Failed/Cancelled 时是「已完成部分」的快照。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateSummary {
    /// 已完成目录检测的书数。
    pub books_checked: usize,
    /// 有新章节下载的书数。
    pub books_updated: usize,
    /// 本次共下载章数。
    pub chapters_downloaded: usize,
    /// 逐本结果（只含已检测或已有下载的书，书架顺序）。
    pub per_book: Vec<BookUpdateResult>,
    /// 输入中 book_id 不合法被跳过的书（不发请求）。
    pub skipped_book_ids: Vec<String>,
}

impl UpdateSummary {
    pub fn message(&self) -> String {
        format!(
            "更新完成：检测 {} 本，{} 本有新章节，共下载 {} 章",
            self.books_checked, self.books_updated, self.chapters_downloaded
        )
    }
}

/// 一键更新状态（UI 按此画横幅与按钮可用性）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateState {
    Idle,
    Running {
        phase: UpdatePhase,
        book_id: String,
        title: String,
        /// 第几本（0 起）/ 共几本。
        book_pos: usize,
        book_count: usize,
        /// 正在下载的章目录序号（0 起）；检测阶段为 None。
        chapter_index: Option<u32>,
        /// 本书远程总章数；检测完成前为 None。
        chapter_total: Option<u32>,
    },
    Done(UpdateSummary),
    /// 失败停住（不自动重试）：已完成部分在 summary 里，
    /// [`UpdateFlow::retry`] 从失败步续跑。
    Failed {
        phase: UpdatePhase,
        book_id: Option<String>,
        message: String,
        summary: UpdateSummary,
    },
    /// 用户取消：已完成部分保留，[`UpdateFlow::retry`] 可续跑。
    Cancelled {
        summary: UpdateSummary,
    },
}

impl UpdateState {
    pub fn message(&self) -> String {
        match self {
            UpdateState::Idle => String::from("未更新。点「一键更新」检测并下载新章节"),
            UpdateState::Running {
                phase,
                title,
                book_pos,
                book_count,
                chapter_index,
                chapter_total,
                ..
            } => match (phase, chapter_index, chapter_total) {
                (UpdatePhase::Downloading, Some(index), Some(total)) => format!(
                    "更新中（{}/{}）：《{}》第 {} / {} 章…",
                    book_pos + 1,
                    book_count,
                    title,
                    index + 1,
                    total
                ),
                _ => format!(
                    "更新中（{}/{}）：{}《{}》…",
                    book_pos + 1,
                    book_count,
                    phase.label(),
                    title
                ),
            },
            UpdateState::Done(summary) => summary.message(),
            UpdateState::Failed {
                message, summary, ..
            } => format!(
                "更新失败：{}（已下载 {} 章，可重试续跑）",
                message, summary.chapters_downloaded
            ),
            UpdateState::Cancelled { summary } => format!(
                "已取消更新（已下载 {} 章，可继续）",
                summary.chapters_downloaded
            ),
        }
    }

    pub fn is_running(&self) -> bool {
        matches!(self, UpdateState::Running { .. })
    }
}

/// 一键更新进度事件（UI 横幅/日志用；与动作分开，
/// 事件只报进度、不要求执行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateEvent {
    /// 开始检测一本书的目录。
    Checking {
        book_id: String,
        title: String,
        book_pos: usize,
        book_count: usize,
    },
    /// 检测完成：远程共 `remote_latest` 章，待下载 `pending` 章。
    Checked {
        book_id: String,
        title: String,
        book_pos: usize,
        book_count: usize,
        remote_latest: u32,
        pending: u32,
    },
    /// 一章下载完成：哪本书、第几章（`chapter_index` 0 起，
    /// 本书共 `chapter_total` 章）、本次待下载进度
    /// `pending_pos`/`pending_total`、累计已下载章数。
    ChapterProgress {
        book_id: String,
        title: String,
        book_pos: usize,
        book_count: usize,
        chapter_index: u32,
        chapter_total: u32,
        pending_pos: u32,
        pending_total: u32,
        chapters_downloaded_total: usize,
    },
    /// 一本书处理完（无新章节时 downloaded 为 0）。
    BookDone {
        book_id: String,
        title: String,
        book_pos: usize,
        book_count: usize,
        downloaded: usize,
        remote_latest: u32,
    },
    /// 全部完成，带最终汇总。
    Finished { summary: UpdateSummary },
    /// 失败停住（已完成部分保留在状态机的 summary 里）。
    Failed {
        book_id: Option<String>,
        message: String,
    },
}

/// 一键更新产出的动作，固件逐个执行。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateAction {
    /// 阻塞执行这个 HTTP 请求，响应喂回 `on_response`；
    /// 传输失败喂 `on_transport_error`。
    Http(HttpRequest),
    /// 一章正文已下载：调用方落 TF 卡并推进本地书架的
    /// `local_latest_chapter` 到 `chapter_index + 1`。
    /// 状态机在交付后即视为该章完成——调用方必须在喂回
    /// 下一个响应前完成落盘（阻塞执行天然满足）。
    ChapterReady {
        book_id: String,
        chapter_index: u32,
        content: ChapterContent,
    },
}

/// 状态机每一步的产出：要执行的动作 + 进度事件。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct UpdateStep {
    pub actions: Vec<UpdateAction>,
    pub events: Vec<UpdateEvent>,
}

impl UpdateStep {
    pub fn is_empty(&self) -> bool {
        self.actions.is_empty() && self.events.is_empty()
    }
}

/// 单本书的工作状态（状态机内部游标）。
struct BookWork {
    book: LocalBook,
    remote_latest: Option<u32>,
    directory: Vec<ChapterMeta>,
    /// 待下载章节在 directory 中的位置（按顺序）。
    pending: Vec<usize>,
    /// pending 中下一个要下载的位置。
    next_pending: usize,
    downloaded_chapters: Vec<u32>,
}

impl BookWork {
    fn result(&self) -> BookUpdateResult {
        BookUpdateResult {
            book_id: self.book.book_id.clone(),
            title: self.book.title.clone(),
            local_before: self.book.local_latest_chapter,
            remote_latest: self.remote_latest,
            downloaded_chapters: self.downloaded_chapters.clone(),
        }
    }
}

/// 本地书架一键更新状态机：逐本检测 → 逐章下载。
///
/// 输入是本地书架快照（[`LocalBook`] 列表，含每本本地已
/// 下载章数）。**不自动联网**：只有用户手动 `start()` 才
/// 发请求；失败/取消保留已完成进度，`retry()` 从失败步
/// 续跑、已下载章节不重下。重复 book_id 去重（保留首次），
/// book_id 不合法的书跳过并记入汇总 `skipped_book_ids`。
pub struct UpdateFlow {
    config: Option<SyncConfig>,
    state: UpdateState,
    books: Vec<BookWork>,
    current: usize,
    phase: UpdatePhase,
    skipped_book_ids: Vec<String>,
}

impl Default for UpdateFlow {
    fn default() -> Self {
        Self::new(None)
    }
}

impl UpdateFlow {
    pub fn new(config: Option<SyncConfig>) -> Self {
        Self {
            config,
            state: UpdateState::Idle,
            books: Vec::new(),
            current: 0,
            phase: UpdatePhase::Checking,
            skipped_book_ids: Vec::new(),
        }
    }

    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    /// 当前已完成部分的汇总快照（任何状态都可查）。
    pub fn summary(&self) -> UpdateSummary {
        let per_book: Vec<BookUpdateResult> = self
            .books
            .iter()
            .filter(|w| w.remote_latest.is_some() || !w.downloaded_chapters.is_empty())
            .map(BookWork::result)
            .collect();
        UpdateSummary {
            books_checked: self
                .books
                .iter()
                .filter(|w| w.remote_latest.is_some())
                .count(),
            books_updated: self
                .books
                .iter()
                .filter(|w| !w.downloaded_chapters.is_empty())
                .count(),
            chapters_downloaded: self.books.iter().map(|w| w.downloaded_chapters.len()).sum(),
            per_book,
            skipped_book_ids: self.skipped_book_ids.clone(),
        }
    }

    /// 设置/更换配置。更新进行中拒绝更换。
    pub fn set_config(&mut self, config: Option<SyncConfig>) -> bool {
        if self.state.is_running() {
            return false;
        }
        self.config = config;
        true
    }

    /// 用户手动开始一键更新。无配置时进 Failed（游标保留，
    /// 设置好配置后 `retry()` 续跑）；书单为空直接 Done。
    /// 进行中重复调用忽略。
    pub fn start(&mut self, books: Vec<LocalBook>) -> UpdateStep {
        if self.state.is_running() {
            return UpdateStep::default();
        }
        self.books = Vec::new();
        self.skipped_book_ids = Vec::new();
        for book in books {
            if !valid_id(&book.book_id) {
                self.skipped_book_ids.push(book.book_id);
            } else if !self.books.iter().any(|w| w.book.book_id == book.book_id) {
                self.books.push(BookWork {
                    book,
                    remote_latest: None,
                    directory: Vec::new(),
                    pending: Vec::new(),
                    next_pending: 0,
                    downloaded_chapters: Vec::new(),
                });
            }
        }
        self.current = 0;
        self.phase = UpdatePhase::Checking;
        let mut step = UpdateStep::default();
        if self.books.is_empty() {
            self.finish(&mut step);
            return step;
        }
        if self.config.is_none() {
            self.fail(&mut step, "请先设置服务器地址与同步 Token");
            return step;
        }
        self.issue_current(&mut step);
        step
    }

    /// 取消：停在 Cancelled，已完成部分保留，`retry()` 续跑。
    /// 已发出请求的迟到响应会被 `on_response` 忽略。
    pub fn cancel(&mut self) -> UpdateStep {
        if self.state.is_running() {
            self.state = UpdateState::Cancelled {
                summary: self.summary(),
            };
        }
        UpdateStep::default()
    }

    /// 从失败/取消处续跑：检测失败重查同一本目录，
    /// 下载失败重下同一章，已完成章节不重下。
    /// 其它状态调用无动作。
    pub fn retry(&mut self) -> UpdateStep {
        if !matches!(
            self.state,
            UpdateState::Failed { .. } | UpdateState::Cancelled { .. }
        ) {
            return UpdateStep::default();
        }
        let mut step = UpdateStep::default();
        if self.current >= self.books.len() {
            self.finish(&mut step);
            return step;
        }
        if self.config.is_none() {
            self.fail(&mut step, "请先设置服务器地址与同步 Token");
            return step;
        }
        self.issue_current(&mut step);
        step
    }

    /// 固件把 HTTP 响应喂回，返回下一步动作与进度事件。
    pub fn on_response(&mut self, status: u16, body: &[u8]) -> UpdateStep {
        if !self.state.is_running() || self.current >= self.books.len() {
            return UpdateStep::default();
        }
        let mut step = UpdateStep::default();
        match self.phase {
            UpdatePhase::Checking => match parse_directory(status, body) {
                Ok(directory) => {
                    let remote_latest = directory.len() as u32;
                    let (book_id, title, pending_count) = {
                        let work = &mut self.books[self.current];
                        work.remote_latest = Some(remote_latest);
                        // 待下载 = 目录序号 >= 本地已有章数的尾部；
                        // 本地比远程还多（远程缩水）时为空，不删本地。
                        work.pending = directory
                            .iter()
                            .enumerate()
                            .filter(|(_, meta)| meta.index >= work.book.local_latest_chapter)
                            .map(|(pos, _)| pos)
                            .collect();
                        work.directory = directory;
                        work.next_pending = 0;
                        (
                            work.book.book_id.clone(),
                            work.book.title.clone(),
                            work.pending.len() as u32,
                        )
                    };
                    step.events.push(UpdateEvent::Checked {
                        book_id: book_id.clone(),
                        title: title.clone(),
                        book_pos: self.current,
                        book_count: self.books.len(),
                        remote_latest,
                        pending: pending_count,
                    });
                    if pending_count == 0 {
                        step.events.push(UpdateEvent::BookDone {
                            book_id,
                            title,
                            book_pos: self.current,
                            book_count: self.books.len(),
                            downloaded: 0,
                            remote_latest,
                        });
                        self.current += 1;
                        self.phase = UpdatePhase::Checking;
                        self.issue_current(&mut step);
                    } else {
                        self.phase = UpdatePhase::Downloading;
                        self.issue_current(&mut step);
                    }
                }
                Err(e) => self.fail(&mut step, &e.message()),
            },
            UpdatePhase::Downloading => {
                let (book_id, item_id, chapter_index) = {
                    let work = &self.books[self.current];
                    let meta = &work.directory[work.pending[work.next_pending]];
                    (work.book.book_id.clone(), meta.item_id.clone(), meta.index)
                };
                match parse_chapter(status, body, &book_id, &item_id) {
                    Ok(content) => {
                        let (title, pending_pos, pending_total, chapter_total, downloaded) = {
                            let work = &mut self.books[self.current];
                            work.downloaded_chapters.push(chapter_index);
                            work.next_pending += 1;
                            (
                                work.book.title.clone(),
                                work.next_pending as u32,
                                work.pending.len() as u32,
                                work.remote_latest.unwrap_or(0),
                                work.downloaded_chapters.len(),
                            )
                        };
                        step.actions.push(UpdateAction::ChapterReady {
                            book_id: book_id.clone(),
                            chapter_index,
                            content,
                        });
                        step.events.push(UpdateEvent::ChapterProgress {
                            book_id: book_id.clone(),
                            title: title.clone(),
                            book_pos: self.current,
                            book_count: self.books.len(),
                            chapter_index,
                            chapter_total,
                            pending_pos,
                            pending_total,
                            chapters_downloaded_total: self.summary().chapters_downloaded,
                        });
                        if (pending_pos as usize) < pending_total as usize {
                            self.issue_current(&mut step);
                        } else {
                            step.events.push(UpdateEvent::BookDone {
                                book_id,
                                title,
                                book_pos: self.current,
                                book_count: self.books.len(),
                                downloaded,
                                remote_latest: chapter_total,
                            });
                            self.current += 1;
                            self.phase = UpdatePhase::Checking;
                            self.issue_current(&mut step);
                        }
                    }
                    Err(e) => self.fail(&mut step, &e.message()),
                }
            }
        }
        step
    }

    /// 传输层失败（连不上/超时等，固件已归类成用户文案）。
    pub fn on_transport_error(&mut self, message: String) -> UpdateStep {
        let mut step = UpdateStep::default();
        if self.state.is_running() {
            self.fail(&mut step, &SyncError::Transport(message).message());
        }
        step
    }

    /// 发出当前步的请求（检测目录或下载当前章），并把状态
    /// 置为 Running；无书可处理时收尾 Done。
    fn issue_current(&mut self, step: &mut UpdateStep) {
        if self.current >= self.books.len() {
            self.finish(step);
            return;
        }
        let Some(config) = &self.config else {
            self.fail(step, "配置已丢失");
            return;
        };
        let work = &self.books[self.current];
        let book_id = work.book.book_id.clone();
        let title = work.book.title.clone();
        let request = match self.phase {
            UpdatePhase::Checking => {
                step.events.push(UpdateEvent::Checking {
                    book_id: book_id.clone(),
                    title: title.clone(),
                    book_pos: self.current,
                    book_count: self.books.len(),
                });
                config.directory_request(&book_id)
            }
            UpdatePhase::Downloading => {
                let meta = &work.directory[work.pending[work.next_pending]];
                config.chapter_request(&book_id, &meta.item_id)
            }
        };
        match request {
            Ok(request) => {
                let work = &self.books[self.current];
                self.state = UpdateState::Running {
                    phase: self.phase,
                    book_id,
                    title,
                    book_pos: self.current,
                    book_count: self.books.len(),
                    chapter_index: match self.phase {
                        UpdatePhase::Downloading => {
                            Some(work.directory[work.pending[work.next_pending]].index)
                        }
                        UpdatePhase::Checking => None,
                    },
                    chapter_total: work.remote_latest,
                };
                step.actions.push(UpdateAction::Http(request));
            }
            Err(e) => self.fail(step, &e.message()),
        }
    }

    fn finish(&mut self, step: &mut UpdateStep) {
        let summary = self.summary();
        self.state = UpdateState::Done(summary.clone());
        step.events.push(UpdateEvent::Finished { summary });
    }

    fn fail(&mut self, step: &mut UpdateStep, message: &str) {
        let book_id = self.books.get(self.current).map(|w| w.book.book_id.clone());
        self.state = UpdateState::Failed {
            phase: self.phase,
            book_id: book_id.clone(),
            message: String::from(message),
            summary: self.summary(),
        };
        step.events.push(UpdateEvent::Failed {
            book_id,
            message: String::from(message),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    const SHELF_OK: &[u8] = br#"{"resource":"shelf_list","device_id":"d","upstream_status":200,"payload":{"code":0,"data":{"book_shelf_info":[{"book_id":"111","book_name":"A"}]}}}"#;
    const PROGRESS_OK: &[u8] = br#"{"resource":"progress_list","device_id":"d","upstream_status":200,"payload":{"code":0,"data":[{"book_id":"222","item_id":"8001","index":"5","read_progress":9,"read_timestamp":"100","genre_type":"0"}]}}"#;
    const ACK_OK: &[u8] =
        br#"{"code":0,"action":"progress_update","upstream_status":200,"payload":{"code":0}}"#;

    fn flow() -> SyncFlow {
        SyncFlow::new(Some(
            SyncConfig::new("192.168.1.10:18921", "fqtest").unwrap(),
        ))
    }

    fn local(book: &str, item: &str, index: u32, dirty: bool) -> LocalProgress {
        LocalProgress {
            book_id: book.into(),
            item_id: item.into(),
            chapter_index: index,
            char_offset: 10,
            updated_at_secs: 1,
            dirty,
            read_progress: None,
            genre_type: None,
        }
    }

    #[test]
    fn full_sync_shelf_progress_push_done() {
        let mut flow = flow();
        // 本地 111 dirty 待回传；服务端 222 只有远端 → 采用。
        let actions = flow.start(vec![local("111", "9001", 3, true)]);
        assert_eq!(actions.len(), 1);
        let actions = flow.on_response(200, SHELF_OK);
        assert_eq!(actions.len(), 1);
        let actions = flow.on_response(200, PROGRESS_OK);
        // 应产出 111 的回传请求。
        assert_eq!(actions.len(), 1);
        match &actions[0] {
            SyncAction::Http(req) => {
                assert!(req.url.ends_with("/api/v1/account/fanqie/progress/update"));
                assert!(req.account);
            }
        }
        let actions = flow.on_response(200, ACK_OK);
        assert!(actions.is_empty());
        match flow.state() {
            SyncState::Done(summary) => {
                assert_eq!(summary.shelf.len(), 1);
                assert_eq!(summary.adopted.len(), 1);
                assert_eq!(summary.adopted[0].book_id, "222");
                assert_eq!(summary.pushed_book_ids, vec!["111"]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn no_config_fails_without_requests() {
        let mut flow = SyncFlow::default();
        let actions = flow.start(Vec::new());
        assert!(actions.is_empty());
        assert!(matches!(flow.state(), SyncState::Failed { .. }));
    }

    #[test]
    fn failure_stops_and_does_not_retry() {
        let mut flow = flow();
        flow.start(Vec::new());
        let actions = flow.on_response(401, b"{}");
        assert!(actions.is_empty());
        match flow.state() {
            SyncState::Failed { stage, message } => {
                assert_eq!(*stage, SyncStage::Shelf);
                assert!(message.contains("Token"));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        // 迟到响应被忽略，不会复活状态机。
        assert!(flow.on_response(200, SHELF_OK).is_empty());
        assert!(matches!(flow.state(), SyncState::Failed { .. }));
    }

    #[test]
    fn cancel_returns_to_idle_and_ignores_late_response() {
        let mut flow = flow();
        flow.start(Vec::new());
        flow.cancel();
        assert_eq!(*flow.state(), SyncState::Idle);
        assert!(flow.on_response(200, SHELF_OK).is_empty());
    }

    #[test]
    fn transport_error_reports_stage() {
        let mut flow = flow();
        flow.start(Vec::new());
        flow.on_response(200, SHELF_OK);
        flow.on_transport_error(String::from("连不上服务器"));
        match flow.state() {
            SyncState::Failed { stage, message } => {
                assert_eq!(*stage, SyncStage::ProgressList);
                assert_eq!(message, "连不上服务器");
            }
            other => panic!("expected Failed, got {other:?}"),
        }
    }

    fn update_flow() -> UpdateFlow {
        UpdateFlow::new(Some(
            SyncConfig::new("192.168.1.10:18921", "fqtest").unwrap(),
        ))
    }

    fn local_book(id: &str, title: &str, local_latest: u32) -> LocalBook {
        let mut book = LocalBook::new(String::from(id), String::from(title));
        book.local_latest_chapter = local_latest;
        book
    }

    fn directory_body(chapters: u32, item_base: u32) -> Vec<u8> {
        let items: Vec<String> = (0..chapters)
            .map(|i| {
                alloc::format!(
                    "{{\"item_id\":\"{}\",\"title\":\"第{}章\"}}",
                    item_base + i,
                    i + 1
                )
            })
            .collect();
        alloc::format!(
            "{{\"code\":0,\"data\":{{\"item_data_list\":[{}]}}}}",
            items.join(",")
        )
        .into_bytes()
    }

    fn chapter_body(title: &str) -> Vec<u8> {
        alloc::format!(
            "{{\"code\":0,\"data\":{{\"title\":\"{title}\",\"content\":\"<p>正文{title}</p>\"}}}}"
        )
        .into_bytes()
    }

    fn http_url(step: &UpdateStep) -> String {
        match step.actions.iter().find_map(|a| match a {
            UpdateAction::Http(req) => Some(req.url.clone()),
            _ => None,
        }) {
            Some(url) => url,
            None => panic!("expected Http action, got {:?}", step.actions),
        }
    }

    #[test]
    fn update_checks_then_downloads_tail_per_book() {
        let mut flow = update_flow();
        // 书一本地 2 章、远程 4 章 → 下第 3、4 章；
        // 书二本地 1 章、远程 1 章 → 无新章节。
        let step = flow.start(vec![
            local_book("111", "书一", 2),
            local_book("222", "书二", 1),
        ]);
        assert!(http_url(&step).ends_with("/api/v1/books/111/directory"));
        assert!(matches!(
            step.events[0],
            UpdateEvent::Checking {
                book_pos: 0,
                book_count: 2,
                ..
            }
        ));

        let step = flow.on_response(200, &directory_body(4, 9001));
        assert!(matches!(
            step.events[0],
            UpdateEvent::Checked {
                remote_latest: 4,
                pending: 2,
                ..
            }
        ));
        assert!(http_url(&step).contains("/api/v1/chapters/9003?book_id=111"));

        let step = flow.on_response(200, &chapter_body("第三章"));
        // 正文交付 + 进度事件（哪本书/第几章/共几章）。
        assert!(matches!(
            &step.actions[0],
            UpdateAction::ChapterReady {
                chapter_index: 2,
                content,
                ..
            } if content.title == "第三章"
        ));
        assert!(matches!(
            step.events[0],
            UpdateEvent::ChapterProgress {
                chapter_index: 2,
                chapter_total: 4,
                pending_pos: 1,
                pending_total: 2,
                chapters_downloaded_total: 1,
                ..
            }
        ));
        assert!(http_url(&step).contains("/api/v1/chapters/9004?book_id=111"));

        let step = flow.on_response(200, &chapter_body("第四章"));
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, UpdateEvent::BookDone { downloaded: 2, .. })));
        // 自动进入下一本检测。
        assert!(http_url(&step).ends_with("/api/v1/books/222/directory"));

        let step = flow.on_response(200, &directory_body(1, 8001));
        assert!(step.actions.is_empty());
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.books_checked, 2);
                assert_eq!(summary.books_updated, 1);
                assert_eq!(summary.chapters_downloaded, 2);
                assert_eq!(summary.per_book[0].downloaded_chapters, vec![2, 3]);
                assert_eq!(summary.per_book[1].downloaded_count(), 0);
                assert!(summary.message().contains("共下载 2 章"));
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_failure_keeps_completed_and_retry_resumes_same_chapter() {
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(2, 9001));
        flow.on_response(200, &chapter_body("第一章"));
        // 第二章下载失败：停住，已下载的第一章保留。
        let step = flow.on_response(500, b"{}");
        assert!(step.actions.is_empty());
        match flow.state() {
            UpdateState::Failed {
                phase,
                summary,
                message,
                ..
            } => {
                assert_eq!(*phase, UpdatePhase::Downloading);
                assert_eq!(summary.chapters_downloaded, 1);
                assert_eq!(summary.per_book[0].downloaded_chapters, vec![0]);
                assert!(message.contains("500"));
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        // 迟到响应不复活；retry 重下第二章而不是从头来。
        assert!(flow.on_response(200, &chapter_body("第二章")).is_empty());
        let step = flow.retry();
        assert!(http_url(&step).contains("/api/v1/chapters/9002?book_id=111"));
        flow.on_response(200, &chapter_body("第二章"));
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.chapters_downloaded, 2);
                assert_eq!(summary.per_book[0].downloaded_chapters, vec![0, 1]);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_cancel_and_check_failure_resume() {
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        // 检测阶段传输失败 → retry 重查目录。
        flow.on_transport_error(String::from("连不上服务器"));
        assert!(matches!(
            flow.state(),
            UpdateState::Failed {
                phase: UpdatePhase::Checking,
                ..
            }
        ));
        let step = flow.retry();
        assert!(http_url(&step).ends_with("/api/v1/books/111/directory"));
        flow.on_response(200, &directory_body(1, 9001));
        // 下载中取消 → Cancelled 保留进度，retry 续下同一章。
        flow.cancel();
        assert!(matches!(flow.state(), UpdateState::Cancelled { .. }));
        assert!(flow.on_response(200, &chapter_body("第一章")).is_empty());
        let step = flow.retry();
        assert!(http_url(&step).contains("/api/v1/chapters/9001?book_id=111"));
        flow.on_response(200, &chapter_body("第一章"));
        assert!(matches!(flow.state(), UpdateState::Done(_)));
    }

    #[test]
    fn update_no_config_empty_and_skipped_books() {
        // 无配置：Failed 且游标保留，配好后 retry 续跑。
        let mut flow = UpdateFlow::default();
        let step = flow.start(vec![local_book("111", "书一", 0)]);
        assert!(step.actions.is_empty());
        assert!(matches!(flow.state(), UpdateState::Failed { .. }));
        assert!(flow.set_config(Some(
            SyncConfig::new("192.168.1.10:18921", "fqtest").unwrap()
        )));
        assert!(http_url(&flow.retry()).ends_with("/api/v1/books/111/directory"));

        // 空书单直接 Done；不合法 id 跳过记账、重复去重。
        let mut flow = update_flow();
        flow.start(Vec::new());
        assert!(matches!(flow.state(), UpdateState::Done(_)));
        let step = flow.start(vec![
            local_book("bad", "坏 id", 0),
            local_book("111", "书一", 0),
            local_book("111", "书一重复", 0),
        ]);
        assert!(http_url(&step).ends_with("/api/v1/books/111/directory"));
        flow.on_response(200, &directory_body(0, 9001));
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.skipped_book_ids, vec!["bad"]);
                assert_eq!(summary.books_checked, 1);
                assert_eq!(summary.chapters_downloaded, 0);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn sync_screen_geometry_meets_touch_minimums() {
        assert!(sync_status_banner_rect().h >= 48);
        for i in 0..SYNC_BUTTON_COUNT {
            let rect = sync_button_rect(i);
            assert!(rect.h >= 56, "button {i} too short");
            assert!(rect.y + rect.h <= 480, "button {i} off screen");
        }
    }
}
