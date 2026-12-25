//! 手动同步状态机 + 同步屏几何。
//!
//! # 流程（串行，账号操作遵守 pacing）
//!
//! ```text
//! Idle --start()--> FetchingShelf --ok--> TitleEnrich(逐本查目录补书名)
//!        --> FetchingProgress --ok--> 冲突判定
//!        --有待回传--> PushingProgress(逐本) --全部完成--> Done(summary)
//! 书架/进度/回传任一步失败 --> Failed(stage, message)（停住，不自动重试）
//! 补书名失败只跳过该本（不阻塞同步，书名下次同步再补）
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
//! # 书架书名补齐（TitleEnrich）
//!
//! 真实账号书架条目只有 `book_id/serial_count/genre_type`、
//! 无书名作者（2026-12-26 联调）。拉到书架后先用调用方
//! 传入的本地已知书名（本地索引里已补齐的）填空缺，仍缺
//! 书名的逐本查目录、用 `book_info` 补书名/作者、目录
//! 长度顺带刷新章数。目录请求带节流标记（固件间隔 ≥1s），
//! 单本失败（传输/业务/无 book_info）只跳过该本、不阻塞
//! 后续进度同步；401/403/429 是全局问题，放弃剩余补齐
//! 直接进进度步让它在那里如实失败。补齐结果随 summary
//! 交付，调用方并入本地书架索引持久化，下次同步靠本地
//! 已知书名不再重复请求。
//!
//! # 一键更新（[`UpdateFlow`]）
//!
//! 本地书架「一键更新」是另一台独立状态机：逐本查目录
//! （检测远端章数）→ 分批下载本地缺失的尾部章节 → 下一本。
//! 每本书单次更新最多下载 [`MAX_CHAPTERS_PER_UPDATE`]
//! 章（Maicy 2026-12-26 定：别全下整本书，100 章够看；
//! 再点一次更新继续下下一段）。新书（本地 0 章、远端
//! 上千章）与已有本地章节的书同一上限；只有用户手动
//! 「强制下载全部」（`start_with_force_all(.., true)`）
//! 才不受上限、一次下完远端全部缺失章节。
//! 下载走批量接口 `GET /api/v1/chapters/batch`，每批至多
//! [`crate::CHAPTER_BATCH_SIZE`] 章；单章接口只作回退：
//! 整批失败（传输/业务/形状错误）时本批各章逐章单拉，
//! 批量响应缺哪章就只单拉哪章（401/403/429 是全局问题、
//! 单拉也救不了，直接进失败态）。同样手动触发、串行
//! 阻塞、不自动重试整轮；失败/取消保留已完成进度与已
//! 缓冲未交付的章节，[`UpdateFlow::retry`] 从失败的批/章
//! 续跑，已下载章节不重下。交付仍逐章、按目录顺序：
//! 一批到手后按序产出 [`UpdateAction::ChapterReady`] 给
//! 调用方落 TF 卡（缺章之后的已到手章节先缓冲、等缺章
//! 单拉补齐再交付，不跳章），进度事件（哪本书/第几章/
//! 共几章）逐章走 [`UpdateEvent`]。

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use reader_core::num_input::Rect;

use reader_core::shelf::LocalBook;

use crate::api::{
    parse_chapter, parse_chapters_batch, parse_directory_info, parse_progress_list,
    parse_progress_update_ack, parse_shelf, valid_id, ChapterContent, ChapterMeta, HttpRequest,
    ProgressUpdate, ShelfBook, SyncConfig, SyncError, CHAPTER_BATCH_SIZE,
};
use crate::progress::{resolve_progress, ConflictDecision, LocalProgress, RemoteProgress};

/// 同步屏按钮数：开始同步 / 服务器地址 / 同步 Token / 返回。
pub const SYNC_BUTTON_COUNT: usize = 4;

/// 一键更新每本书单次最多下载章数（Maicy 2026-12-26）：
/// 长篇整本上千章不全下，100 章够看，再点更新续下。
/// 强制下载全部（force_all）不受此上限。
pub const MAX_CHAPTERS_PER_UPDATE: usize = 100;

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
    /// 逐本查目录补齐缺失的书名/作者（失败跳过不阻塞）。
    TitleEnrich,
    ProgressList,
    ProgressPush,
}

impl SyncStage {
    pub fn label(&self) -> &'static str {
        match self {
            SyncStage::Shelf => "拉取书架",
            SyncStage::TitleEnrich => "补齐书名",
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
    /// 本次查目录补齐书名的书数。
    pub titles_enriched: usize,
    /// 本次仍缺书名的书数（补齐失败/无 book_info，下次
    /// 同步再补；书架显示回退标注过的 book_id）。
    pub titles_missing: usize,
}

impl SyncSummary {
    /// 状态横幅文案（一眼看懂，不堆数字细节）。
    pub fn message(&self) -> String {
        let mut message = format!(
            "同步完成：书架 {} 本，采用服务端进度 {} 本，回传 {} 本",
            self.shelf.len(),
            self.adopted.len(),
            self.pushed_book_ids.len()
        );
        if self.titles_enriched > 0 {
            message.push_str(&format!("，补齐书名 {} 本", self.titles_enriched));
        }
        if self.titles_missing > 0 {
            message.push_str(&format!("，{} 本书名待补", self.titles_missing));
        }
        message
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
    /// 传输失败喂 `on_transport_error`。`paced` 请求
    /// （account 与补书名的目录请求）之间固件须至少间隔
    /// `REQUEST_PACING_MS`（服务端 429 口径）。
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
    /// 本地已知书名（book_id → 条目）：拉到书架后先填空缺，
    /// 已知的不再查目录。start 时由调用方从本地索引传入。
    known_titles: BTreeMap<String, ShelfBook>,
    /// 待补书名队列（book_id，逐本查目录，串行节流）。
    enrich_queue: Vec<String>,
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
            known_titles: BTreeMap::new(),
            enrich_queue: Vec::new(),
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
        self.start_with_known(local, Vec::new())
    }

    /// 同 [`SyncFlow::start`]，另传本地已知书名清单
    /// （本地书架索引 + 离线缓存里已补齐的条目）：账号
    /// 书架条目本身无书名，先用已知书名填空缺，仍缺的
    /// 才逐本查目录补齐——补齐过一次的书下次同步不再
    /// 重复请求。
    pub fn start_with_known(
        &mut self,
        local: Vec<LocalProgress>,
        known_titles: Vec<ShelfBook>,
    ) -> Vec<SyncAction> {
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
        self.known_titles = known_titles
            .into_iter()
            .filter(|book| !book.needs_title())
            .map(|book| (book.book_id.clone(), book))
            .collect();
        self.enrich_queue = Vec::new();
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
            self.enrich_queue.clear();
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
                    self.begin_title_enrich()
                }
                Err(e) => self.fail(stage, &e.message()),
            },
            SyncStage::TitleEnrich => self.on_enrich_response(status, body),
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
    /// 补书名阶段的传输失败只跳过该本、不阻塞同步；
    /// 其余阶段停住等用户重试。
    pub fn on_transport_error(&mut self, message: String) -> Vec<SyncAction> {
        let SyncState::Running { stage } = self.state else {
            return Vec::new();
        };
        if stage == SyncStage::TitleEnrich {
            self.summary.titles_missing += 1;
            if !self.enrich_queue.is_empty() {
                self.enrich_queue.remove(0);
            }
            return self.next_enrich_or_progress();
        }
        self.fail(stage, &SyncError::Transport(message).message())
    }

    fn fail(&mut self, stage: SyncStage, message: &str) -> Vec<SyncAction> {
        self.state = SyncState::Failed {
            stage,
            message: String::from(message),
        };
        self.enrich_queue.clear();
        self.push_queue.clear();
        Vec::new()
    }

    /// 书架到手：先用本地已知书名填空缺，仍缺书名的排队
    /// 逐本查目录；都不缺则直接进进度步（零额外请求）。
    fn begin_title_enrich(&mut self) -> Vec<SyncAction> {
        for book in &mut self.shelf {
            if book.needs_title() {
                if let Some(known) = self.known_titles.get(&book.book_id) {
                    book.title = known.title.clone();
                    if book.author.trim().is_empty() {
                        book.author = known.author.clone();
                    }
                }
            }
        }
        self.enrich_queue = self
            .shelf
            .iter()
            .filter(|book| book.needs_title())
            .map(|book| book.book_id.clone())
            .collect();
        self.next_enrich_or_progress()
    }

    /// 发下一本的目录补齐请求；队列空则进进度步。
    /// 目录请求带 `paced` 标记，固件执行时与上一节流
    /// 请求至少间隔 1 秒（逐本补齐不能连打上游）。
    fn next_enrich_or_progress(&mut self) -> Vec<SyncAction> {
        while let Some(book_id) = self.enrich_queue.first().cloned() {
            let Some(config) = &self.config else {
                return self.fail(SyncStage::TitleEnrich, "配置已丢失");
            };
            match config.directory_request(&book_id) {
                Ok(request) => {
                    self.state = SyncState::Running {
                        stage: SyncStage::TitleEnrich,
                    };
                    return vec![SyncAction::Http(request)];
                }
                Err(_) => {
                    // id 不合法（解析层已过滤，理论上到不了）：
                    // 跳过该本，不阻塞同步。
                    self.summary.titles_missing += 1;
                    self.enrich_queue.remove(0);
                }
            }
        }
        self.state = SyncState::Running {
            stage: SyncStage::ProgressList,
        };
        match &self.config {
            Some(config) => vec![SyncAction::Http(config.progress_list_request())],
            None => self.fail(SyncStage::ProgressList, "配置已丢失"),
        }
    }

    /// 一本目录补齐的响应：成功用 book_info 填书名/作者
    /// （章数顺带刷新）；失败只跳过该本。401/403/429 是
    /// 全局问题（token/开关/限速），逐本重试只会连打，
    /// 放弃剩余补齐直接进进度步，由进度步如实失败。
    fn on_enrich_response(&mut self, status: u16, body: &[u8]) -> Vec<SyncAction> {
        let Some(book_id) = self.enrich_queue.first().cloned() else {
            return self.next_enrich_or_progress();
        };
        match parse_directory_info(status, body) {
            Ok(directory) => {
                let filled = self
                    .shelf
                    .iter_mut()
                    .find(|book| book.book_id == book_id)
                    .is_some_and(|book| book.apply_directory(&directory));
                if filled {
                    self.summary.titles_enriched += 1;
                } else {
                    // 目录拿到了但无 book_info/书名：仍缺，
                    // 下次同步再补，显示回退 book_id。
                    self.summary.titles_missing += 1;
                }
                self.enrich_queue.remove(0);
                self.next_enrich_or_progress()
            }
            Err(SyncError::Unauthorized | SyncError::AccountDisabled | SyncError::RateLimited) => {
                self.summary.titles_missing += self.enrich_queue.len();
                self.enrich_queue.clear();
                self.next_enrich_or_progress()
            }
            Err(_) => {
                self.summary.titles_missing += 1;
                self.enrich_queue.remove(0);
                self.next_enrich_or_progress()
            }
        }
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
    /// 逐本查目录、检测远端章数。
    Checking,
    /// 分批下载本地缺失的尾部章节（缺章回退单拉）。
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
    /// 目录检测到的远端总章数；None = 还没检测到这本。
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
        /// 正在下载的章目录序号（0 起，批量请求时为本批
        /// 首个未交付章）；检测阶段为 None。
        chapter_index: Option<u32>,
        /// 本书远端总章数；检测完成前为 None。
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
    /// 目录 `book_info` 补齐了本地缺失的书名/作者：
    /// 调用方把补齐结果写回本地书架并落盘索引，下次
    /// 不再重复查。只在真的补到东西时发出。
    TitleEnriched {
        book_id: String,
        title: String,
        author: Option<String>,
        chapter_count: Option<u64>,
    },
    /// 检测完成：远端共 `remote_latest` 章，待下载 `pending` 章。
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
    /// 批量到手时一个 step 里会有多条 ChapterReady，
    /// 严格按目录顺序排列，末尾可能跟一条 Http（下一批/
    /// 缺章单拉/下一本检测）。状态机在交付后即视为这些
    /// 章完成——调用方必须按序落盘、任一章落盘失败就
    /// 停下不要继续处理本 step 后续动作（否则
    /// local_latest 会跳过未落盘章留缺口），并丢弃状态机
    /// 按书架 local_latest 重新检测。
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

/// 下载阶段在途请求的类型（响应喂回时按此解析）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InFlight {
    None,
    /// 批量请求：pending[next_pending..batch_end]。
    Batch,
    /// 回退单拉：pending[next_pending] 这一章。
    Single,
}

/// 单本书的工作状态（状态机内部游标）。
struct BookWork {
    book: LocalBook,
    remote_latest: Option<u32>,
    directory: Vec<ChapterMeta>,
    /// 待下载章节在 directory 中的位置（按顺序）。
    pending: Vec<usize>,
    /// pending 中下一个**未交付**的位置；之前的都已以
    /// ChapterReady 交付调用方落盘。
    next_pending: usize,
    downloaded_chapters: Vec<u32>,
    /// 已到手但还没交付的章节（pending 位置 → 正文）：
    /// 批量响应里缺章之后的章节先缓冲，等缺章单拉补齐
    /// 后按序交付，绝不跳章交付。失败/取消时保留，
    /// retry 续跑不重下这部分。
    buffered: BTreeMap<usize, ChapterContent>,
    /// 当前批在 pending 中的结束位置（不含）。当前批 =
    /// pending[..batch_end] 中未交付部分；next_pending
    /// 追上 batch_end 后下一批从 batch_end 起切。
    batch_end: usize,
    /// 当前批是否已「定案」：批量响应已处理（可能缺章）
    /// 或整批失败已转入单拉回退。定案后批内未交付章走
    /// 单拉；未定案（请求在途时取消/失败）retry 重发
    /// 同一批批量请求，而不是逐章单拉。
    batch_resolved: bool,
    in_flight: InFlight,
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

/// 本地书架一键更新状态机：逐本检测 → 分批下载。
///
/// 输入是本地书架快照（[`LocalBook`] 列表，含每本本地已
/// 下载章数）。**不自动联网**：只有用户手动 `start()` 才
/// 发请求；新章节每批至多 [`CHAPTER_BATCH_SIZE`] 章走
/// chapters/batch，整批失败/缺章回退单章接口（见模块
/// 文档）。失败/取消保留已完成进度与缓冲章节，`retry()`
/// 从失败的批/章续跑、已下载章节不重下。重复 book_id
/// 去重（保留首次），book_id 不合法的书跳过并记入汇总
/// `skipped_book_ids`。
pub struct UpdateFlow {
    config: Option<SyncConfig>,
    state: UpdateState,
    books: Vec<BookWork>,
    current: usize,
    phase: UpdatePhase,
    skipped_book_ids: Vec<String>,
    /// 本轮是否强制下载全部：true 时每本待下载不截断
    /// 到 [`MAX_CHAPTERS_PER_UPDATE`]，远端缺失一次下完。
    /// start 时定死，retry 续跑沿用本轮口径。
    force_all: bool,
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
            force_all: false,
        }
    }

    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    /// 本轮是否强制下载全部（不受单次 100 章上限）。
    pub fn force_all(&self) -> bool {
        self.force_all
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

    /// 用户手动开始一键更新（普通更新：每本单次最多
    /// [`MAX_CHAPTERS_PER_UPDATE`] 章）。无配置时进
    /// Failed（游标保留，设置好配置后 `retry()` 续跑）；
    /// 书单为空直接 Done。进行中重复调用忽略。
    pub fn start(&mut self, books: Vec<LocalBook>) -> UpdateStep {
        self.start_with_force_all(books, false)
    }

    /// 用户手动开始更新，`force_all` 为真时强制下载
    /// 全部：每本远端缺失章节一次下完、不受单次
    /// [`MAX_CHAPTERS_PER_UPDATE`] 章上限（仍逐批
    /// [`CHAPTER_BATCH_SIZE`] 章串行下载，失败/取消
    /// 保留已下载、`retry()` 沿用强制口径续跑）。
    /// 其余语义与 [`Self::start`] 一致；只能由用户
    /// 明确点选触发，状态机不自动决定强制。
    pub fn start_with_force_all(&mut self, books: Vec<LocalBook>, force_all: bool) -> UpdateStep {
        if self.state.is_running() {
            return UpdateStep::default();
        }
        self.force_all = force_all;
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
                    buffered: BTreeMap::new(),
                    batch_end: 0,
                    batch_resolved: false,
                    in_flight: InFlight::None,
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

    /// 从失败/取消处续跑：检测失败重查同一本目录；
    /// 批量请求在途时中断则重发同一批；已转单拉回退的
    /// 失败章重拉同一章，缓冲的后续章节保留不重下。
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
            UpdatePhase::Checking => match parse_directory_info(status, body) {
                Ok(directory_info) => {
                    let directory = directory_info.chapters;
                    let remote_latest = directory.len() as u32;
                    // 同一次目录请求顺带补齐本地缺失的书名/
                    // 作者（账号书架并入的书常缺书名）：补到
                    // 就发 TitleEnriched 让调用方落盘索引；
                    // book_info 缺失/串书只跳过补齐，检测与
                    // 下载照常（补书名不阻塞更新）。
                    if let Some(info) = &directory_info.book_info {
                        let work = &mut self.books[self.current];
                        let id_ok = info
                            .book_id
                            .as_deref()
                            .is_none_or(|id| id == work.book.book_id);
                        if id_ok
                            && work.book.fill_missing_metadata(
                                info.title.as_deref(),
                                info.author.as_deref(),
                                info.word_count,
                                Some(u64::from(remote_latest)),
                            )
                        {
                            step.events.push(UpdateEvent::TitleEnriched {
                                book_id: work.book.book_id.clone(),
                                title: work.book.title.clone(),
                                author: work.book.author.clone(),
                                chapter_count: work.book.chapter_count,
                            });
                        }
                    }
                    let (book_id, title, pending_count) = {
                        let work = &mut self.books[self.current];
                        work.remote_latest = Some(remote_latest);
                        // 待下载 = 目录序号 >= 本地已有章数的尾部；
                        // 普通更新单次最多 MAX_CHAPTERS_PER_UPDATE
                        // 章（新书本地 0 章、已有本地章节同一上限），
                        // 强制下载全部不截断、远端缺失一次下完；
                        // 本地比远端还多（远端缩水）时为空，不删本地。
                        let cap = if self.force_all {
                            usize::MAX
                        } else {
                            MAX_CHAPTERS_PER_UPDATE
                        };
                        work.pending = directory
                            .iter()
                            .enumerate()
                            .filter(|(_, meta)| meta.index >= work.book.local_latest_chapter)
                            .map(|(pos, _)| pos)
                            .take(cap)
                            .collect();
                        work.directory = directory;
                        work.next_pending = 0;
                        work.buffered.clear();
                        work.batch_end = 0;
                        work.batch_resolved = false;
                        work.in_flight = InFlight::None;
                        (
                            work.book.book_id.clone(),
                            work.book.display_title(),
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
            UpdatePhase::Downloading => match self.books[self.current].in_flight {
                InFlight::Batch => {
                    let (book_id, item_ids) = {
                        let work = &self.books[self.current];
                        let item_ids = (work.next_pending..work.batch_end)
                            .map(|pos| work.directory[work.pending[pos]].item_id.clone())
                            .collect::<Vec<_>>();
                        (work.book.book_id.clone(), item_ids)
                    };
                    let refs: Vec<&str> = item_ids.iter().map(String::as_str).collect();
                    match parse_chapters_batch(status, body, &book_id, &refs) {
                        Ok(contents) => {
                            // 到手的章先进缓冲，advance 按序交付；
                            // 缺章之后的章留在缓冲里等单拉补齐。
                            let work = &mut self.books[self.current];
                            work.batch_resolved = true;
                            for content in contents {
                                if let Some(pos) = (work.next_pending..work.batch_end).find(|pos| {
                                    work.directory[work.pending[*pos]].item_id == content.item_id
                                }) {
                                    work.buffered.entry(pos).or_insert(content);
                                }
                            }
                            self.advance_download(&mut step);
                        }
                        // 401/403/429 是全局问题，单拉也救不了：
                        // 直接进失败态，不浪费回退请求。
                        Err(e)
                            if matches!(
                                e,
                                SyncError::Unauthorized
                                    | SyncError::AccountDisabled
                                    | SyncError::RateLimited
                            ) =>
                        {
                            self.fail(&mut step, &e.message())
                        }
                        Err(_) => {
                            // 整批失败（业务码/形状/5xx）：本批
                            // 各章回退逐章单拉，下一批仍先走批量。
                            self.books[self.current].batch_resolved = true;
                            self.advance_download(&mut step);
                        }
                    }
                }
                InFlight::Single => {
                    let (book_id, item_id) = {
                        let work = &self.books[self.current];
                        let meta = &work.directory[work.pending[work.next_pending]];
                        (work.book.book_id.clone(), meta.item_id.clone())
                    };
                    match parse_chapter(status, body, &book_id, &item_id) {
                        Ok(content) => {
                            let work = &mut self.books[self.current];
                            let pos = work.next_pending;
                            work.buffered.insert(pos, content);
                            self.advance_download(&mut step);
                        }
                        // 单拉也失败才进失败态：已交付与缓冲的
                        // 章节保留，retry 重拉这一章续跑。
                        Err(e) => self.fail(&mut step, &e.message()),
                    }
                }
                // 下载阶段必有在途请求；万一状态不一致也按
                // 推进处理（补发请求），不卡死在 Running。
                InFlight::None => self.advance_download(&mut step),
            },
        }
        step
    }

    /// 传输层失败（连不上/超时等，固件已归类成用户文案）。
    /// 批量请求传输失败按整批失败处理：本批回退逐章单拉，
    /// 单拉再失败才进失败态；检测/单拉的传输失败直接停住。
    pub fn on_transport_error(&mut self, message: String) -> UpdateStep {
        let mut step = UpdateStep::default();
        if self.state.is_running() {
            let batch_in_flight = self.phase == UpdatePhase::Downloading
                && self.current < self.books.len()
                && self.books[self.current].in_flight == InFlight::Batch;
            if batch_in_flight {
                self.books[self.current].batch_resolved = true;
                self.advance_download(&mut step);
            } else {
                self.fail(&mut step, &SyncError::Transport(message).message());
            }
        }
        step
    }

    /// 发出当前步的请求并把状态置为 Running；无书可处理
    /// 时收尾 Done。检测阶段发目录请求，下载阶段交给
    /// [`Self::advance_download`]（交付缓冲 + 决定下一请求）。
    fn issue_current(&mut self, step: &mut UpdateStep) {
        if self.current >= self.books.len() {
            self.finish(step);
            return;
        }
        if self.phase == UpdatePhase::Downloading {
            self.advance_download(step);
            return;
        }
        let Some(config) = &self.config else {
            self.fail(step, "配置已丢失");
            return;
        };
        let work = &self.books[self.current];
        let book_id = work.book.book_id.clone();
        let title = work.book.display_title();
        let chapter_total = work.remote_latest;
        step.events.push(UpdateEvent::Checking {
            book_id: book_id.clone(),
            title: title.clone(),
            book_pos: self.current,
            book_count: self.books.len(),
        });
        match config.directory_request(&book_id) {
            Ok(request) => {
                self.state = UpdateState::Running {
                    phase: UpdatePhase::Checking,
                    book_id,
                    title,
                    book_pos: self.current,
                    book_count: self.books.len(),
                    chapter_index: None,
                    chapter_total,
                };
                step.actions.push(UpdateAction::Http(request));
            }
            Err(e) => self.fail(step, &e.message()),
        }
    }

    /// 下载阶段推进：先把缓冲里连续到手的章节按序逐章
    /// 交付（ChapterReady + ChapterProgress），然后决定
    /// 下一个请求——本书下完进下一本检测；当前批已定案
    /// 且下一章缺失则单拉回退这一章；否则切下一批
    /// （至多 [`CHAPTER_BATCH_SIZE`] 章）走批量接口。
    /// retry 时也走这里：未定案的批重发批量、已定案的
    /// 缺章重拉单章，缓冲章节不重下。
    fn advance_download(&mut self, step: &mut UpdateStep) {
        loop {
            let content = {
                let work = &mut self.books[self.current];
                work.buffered.remove(&work.next_pending)
            };
            match content {
                Some(content) => self.deliver_chapter(step, content),
                None => break,
            }
        }
        if self.books[self.current].next_pending >= self.books[self.current].pending.len() {
            let (book_id, title, downloaded, remote_latest) = {
                let work = &mut self.books[self.current];
                work.in_flight = InFlight::None;
                (
                    work.book.book_id.clone(),
                    work.book.display_title(),
                    work.downloaded_chapters.len(),
                    work.remote_latest.unwrap_or(0),
                )
            };
            step.events.push(UpdateEvent::BookDone {
                book_id,
                title,
                book_pos: self.current,
                book_count: self.books.len(),
                downloaded,
                remote_latest,
            });
            self.current += 1;
            self.phase = UpdatePhase::Checking;
            self.issue_current(step);
            return;
        }
        let Some(config) = &self.config else {
            self.fail(step, "配置已丢失");
            return;
        };
        let work = &self.books[self.current];
        let book_id = work.book.book_id.clone();
        let title = work.book.display_title();
        let pos = work.next_pending;
        let chapter_index = work.directory[work.pending[pos]].index;
        let chapter_total = work.remote_latest;
        // 当前批已定案且这一章不在缓冲里 = 缺章（或整批
        // 失败）：只单拉这一章。否则发批量：未定案的批
        // （retry 重发）沿用原批范围，新批从 pos 起切。
        let (request, in_flight, batch_end, batch_resolved) =
            if pos < work.batch_end && work.batch_resolved {
                let item_id = &work.directory[work.pending[pos]].item_id;
                (
                    config.chapter_request(&book_id, item_id),
                    InFlight::Single,
                    work.batch_end,
                    true,
                )
            } else {
                let end = if pos < work.batch_end {
                    work.batch_end
                } else {
                    core::cmp::min(pos + CHAPTER_BATCH_SIZE, work.pending.len())
                };
                let item_ids: Vec<&str> = work.pending[pos..end]
                    .iter()
                    .map(|p| work.directory[*p].item_id.as_str())
                    .collect();
                (
                    config.chapters_batch_request(&book_id, &item_ids),
                    InFlight::Batch,
                    end,
                    false,
                )
            };
        match request {
            Ok(request) => {
                let work = &mut self.books[self.current];
                work.in_flight = in_flight;
                work.batch_end = batch_end;
                work.batch_resolved = batch_resolved;
                self.state = UpdateState::Running {
                    phase: UpdatePhase::Downloading,
                    book_id,
                    title,
                    book_pos: self.current,
                    book_count: self.books.len(),
                    chapter_index: Some(chapter_index),
                    chapter_total,
                };
                step.actions.push(UpdateAction::Http(request));
            }
            Err(e) => self.fail(step, &e.message()),
        }
    }

    /// 交付一章：记账（downloaded/next_pending 推进）+
    /// ChapterReady 动作 + ChapterProgress 事件。标题缺失
    /// 时用目录标题补，book/item id 以目录为准归一。
    fn deliver_chapter(&mut self, step: &mut UpdateStep, mut content: ChapterContent) {
        let (book_id, title, chapter_index, pending_pos, pending_total, chapter_total) = {
            let work = &mut self.books[self.current];
            let meta = &work.directory[work.pending[work.next_pending]];
            let chapter_index = meta.index;
            if content.title.is_empty() {
                content.title = meta.title.clone();
            }
            content.book_id = work.book.book_id.clone();
            content.item_id = meta.item_id.clone();
            work.downloaded_chapters.push(chapter_index);
            work.next_pending += 1;
            (
                work.book.book_id.clone(),
                work.book.display_title(),
                chapter_index,
                work.next_pending as u32,
                work.pending.len() as u32,
                work.remote_latest.unwrap_or(0),
            )
        };
        step.actions.push(UpdateAction::ChapterReady {
            book_id: book_id.clone(),
            chapter_index,
            content,
        });
        step.events.push(UpdateEvent::ChapterProgress {
            book_id,
            title,
            book_pos: self.current,
            book_count: self.books.len(),
            chapter_index,
            chapter_total,
            pending_pos,
            pending_total,
            chapters_downloaded_total: self.summary().chapters_downloaded,
        });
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

    // 真实账号书架形状（2026-12-26 联调）：条目只有
    // book_id/serial_count/genre_type，无书名作者。
    const SHELF_NO_TITLES: &[u8] = br#"{"resource":"shelf_list","device_id":"d","upstream_status":200,"payload":{"code":0,"data":{"book_shelf_info_all":[{"book_id":"111","serial_count":"2","genre_type":"1"},{"book_id":"222","serial_count":"3","genre_type":"1"}]}}}"#;
    const PROGRESS_EMPTY: &[u8] = br#"{"resource":"progress_list","device_id":"d","upstream_status":200,"payload":{"code":0,"data":[]}}"#;

    fn directory_with_book_info(book_id: &str, title: &str, author: &str) -> Vec<u8> {
        alloc::format!(
            "{{\"code\":0,\"data\":{{\"book_info\":{{\"book_id\":\"{book_id}\",\"book_name\":\"{title}\",\"author\":\"{author}\",\"serial_count\":\"2\"}},\"item_data_list\":[{{\"item_id\":\"9001\",\"title\":\"第一章\"}},{{\"item_id\":\"9002\",\"title\":\"第二章\"}}]}}}}"
        )
        .into_bytes()
    }

    fn sync_http(actions: &[SyncAction]) -> &HttpRequest {
        match actions {
            [SyncAction::Http(req)] => req,
            other => panic!("expected one Http action, got {other:?}"),
        }
    }

    #[test]
    fn sync_enriches_missing_titles_via_directory() {
        let mut flow = flow();
        flow.start(Vec::new());
        // 书架两本都缺书名 → 逐本查目录（节流标记必须带）。
        let actions = flow.on_response(200, SHELF_NO_TITLES);
        let req = sync_http(&actions);
        assert!(req.url.ends_with("/api/v1/books/111/directory"));
        assert!(req.paced, "补书名目录请求必须节流 ≥1s");
        assert!(matches!(
            flow.state(),
            SyncState::Running {
                stage: SyncStage::TitleEnrich
            }
        ));
        let actions = flow.on_response(200, &directory_with_book_info("111", "剑来", "烽火戏诸侯"));
        assert!(sync_http(&actions)
            .url
            .ends_with("/api/v1/books/222/directory"));
        let actions = flow.on_response(
            200,
            &directory_with_book_info("222", "雾桥夜话集", "林晚舟"),
        );
        // 补齐完进进度步。
        assert!(sync_http(&actions)
            .url
            .ends_with("/api/v1/account/fanqie/library"));
        let actions = flow.on_response(200, PROGRESS_EMPTY);
        assert!(actions.is_empty());
        match flow.state() {
            SyncState::Done(summary) => {
                assert_eq!(summary.titles_enriched, 2);
                assert_eq!(summary.titles_missing, 0);
                assert_eq!(summary.shelf[0].title, "剑来");
                assert_eq!(summary.shelf[0].author, "烽火戏诸侯");
                // 章数顺带以目录长度刷新。
                assert_eq!(summary.shelf[0].chapter_count, Some(2));
                assert_eq!(summary.shelf[1].title, "雾桥夜话集");
                assert!(summary.message().contains("补齐书名 2 本"));
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn sync_title_enrich_failure_does_not_block_sync() {
        let mut flow = flow();
        flow.start(Vec::new());
        flow.on_response(200, SHELF_NO_TITLES);
        // 第一本目录业务错误 → 跳过，继续补第二本。
        let actions = flow.on_response(200, br#"{"code":110,"message":"empty"}"#);
        assert!(sync_http(&actions)
            .url
            .ends_with("/api/v1/books/222/directory"));
        // 第二本传输失败 → 同样跳过，进进度步，同步照常完成。
        let actions = flow.on_transport_error(String::from("连不上服务器"));
        assert!(sync_http(&actions)
            .url
            .ends_with("/api/v1/account/fanqie/library"));
        flow.on_response(200, PROGRESS_EMPTY);
        match flow.state() {
            SyncState::Done(summary) => {
                assert_eq!(summary.titles_enriched, 0);
                assert_eq!(summary.titles_missing, 2);
                assert!(summary.shelf[0].needs_title());
                assert_eq!(summary.shelf[0].display_title(), "（书名待补）111");
                assert!(summary.message().contains("2 本书名待补"));
            }
            other => panic!("expected Done despite enrich failure, got {other:?}"),
        }
    }

    #[test]
    fn sync_known_titles_skip_directory_requests() {
        let mut flow = flow();
        // 本地索引已补齐过 111：只查 222 的目录。
        flow.start_with_known(
            Vec::new(),
            vec![ShelfBook {
                book_id: "111".into(),
                title: "剑来".into(),
                author: "烽火戏诸侯".into(),
                chapter_count: Some(2),
                genre_type: None,
            }],
        );
        let actions = flow.on_response(200, SHELF_NO_TITLES);
        assert!(sync_http(&actions)
            .url
            .ends_with("/api/v1/books/222/directory"));
        flow.on_response(
            200,
            &directory_with_book_info("222", "雾桥夜话集", "林晚舟"),
        );
        flow.on_response(200, PROGRESS_EMPTY);
        match flow.state() {
            SyncState::Done(summary) => {
                assert_eq!(summary.shelf[0].title, "剑来");
                assert_eq!(summary.titles_enriched, 1);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn sync_enrich_rate_limited_abandons_rest_and_continues() {
        let mut flow = flow();
        flow.start(Vec::new());
        flow.on_response(200, SHELF_NO_TITLES);
        // 429 全局问题：放弃剩余补齐（不再逐本连打），
        // 直接进进度步。
        let actions = flow.on_response(429, b"{}");
        assert!(sync_http(&actions)
            .url
            .ends_with("/api/v1/account/fanqie/library"));
        flow.on_response(200, PROGRESS_EMPTY);
        match flow.state() {
            SyncState::Done(summary) => assert_eq!(summary.titles_missing, 2),
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_directory_check_enriches_missing_title() {
        let mut flow = update_flow();
        // 本地书缺书名（账号书架并入）：检测目录时顺带补齐。
        let step = flow.start(vec![local_book("111", "", 2)]);
        assert!(matches!(
            step.events[0],
            UpdateEvent::Checking { ref title, .. } if title == "（书名待补）111"
        ));
        let step = flow.on_response(200, &directory_with_book_info("111", "剑来", "烽火戏诸侯"));
        // TitleEnriched 先于 Checked，Checked 已用真书名；
        // 本地 2 章=远端 2 章，无待下载直接 BookDone。
        assert!(matches!(
            step.events[0],
            UpdateEvent::TitleEnriched { ref title, ref author, .. }
                if title == "剑来" && author.as_deref() == Some("烽火戏诸侯")
        ));
        assert!(matches!(
            step.events[1],
            UpdateEvent::Checked { ref title, remote_latest: 2, pending: 0, .. }
                if title == "剑来"
        ));
        assert!(matches!(flow.state(), UpdateState::Done(_)));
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

    /// 批量响应 mock（data 数组形态，待联调容错形状之一）：
    /// 给定 item_id 列表，每章标题「章<item_id>」。
    fn batch_body(item_ids: &[u32]) -> Vec<u8> {
        let items: Vec<String> = item_ids
            .iter()
            .map(|id| {
                alloc::format!(
                    "{{\"item_id\":\"{id}\",\"title\":\"章{id}\",\"content\":\"<p>正文{id}</p>\"}}"
                )
            })
            .collect();
        alloc::format!("{{\"code\":0,\"data\":[{}]}}", items.join(",")).into_bytes()
    }

    /// step 里 ChapterReady 的目录序号（交付顺序）。
    fn ready_indices(step: &UpdateStep) -> Vec<u32> {
        step.actions
            .iter()
            .filter_map(|a| match a {
                UpdateAction::ChapterReady { chapter_index, .. } => Some(*chapter_index),
                _ => None,
            })
            .collect()
    }

    /// step 里 ChapterProgress 事件的目录序号（上报顺序）。
    fn progress_indices(step: &UpdateStep) -> Vec<u32> {
        step.events
            .iter()
            .filter_map(|e| match e {
                UpdateEvent::ChapterProgress { chapter_index, .. } => Some(*chapter_index),
                _ => None,
            })
            .collect()
    }

    /// 驱动批量下载到 Done：按每步 Http 的 item_ids 回
    /// 批量响应，收集全部交付章序号（单本书场景）。
    fn drive_batches_to_done(flow: &mut UpdateFlow, mut step: UpdateStep) -> Vec<u32> {
        let mut delivered = Vec::new();
        loop {
            let url = http_url(&step);
            let ids: Vec<u32> = url
                .split("item_ids=")
                .nth(1)
                .expect("batch url")
                .split('&')
                .next()
                .expect("item_ids value")
                .split(',')
                .map(|v| v.parse().expect("numeric item id"))
                .collect();
            step = flow.on_response(200, &batch_body(&ids));
            delivered.extend(ready_indices(&step));
            if matches!(flow.state(), UpdateState::Done(_)) {
                return delivered;
            }
        }
    }

    #[test]
    fn update_checks_then_downloads_tail_per_book() {
        let mut flow = update_flow();
        // 书一本地 2 章、远端 4 章 → 批量下第 3、4 章；
        // 书二本地 1 章、远端 1 章 → 无新章节。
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
        // 一批两章走批量接口，不再逐章单拉。
        assert!(http_url(&step).ends_with("/api/v1/chapters/batch?item_ids=9003,9004&book_id=111"));

        let step = flow.on_response(200, &batch_body(&[9003, 9004]));
        // 两章同 step 按序交付 + 逐章进度事件（哪本书/
        // 第几章/共几章），然后自动进入下一本检测。
        assert_eq!(ready_indices(&step), vec![2, 3]);
        assert_eq!(progress_indices(&step), vec![2, 3]);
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
        assert!(matches!(
            step.events[1],
            UpdateEvent::ChapterProgress {
                chapter_index: 3,
                pending_pos: 2,
                chapters_downloaded_total: 2,
                ..
            }
        ));
        assert!(step
            .events
            .iter()
            .any(|e| matches!(e, UpdateEvent::BookDone { downloaded: 2, .. })));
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
    fn update_downloads_in_batches_of_twenty() {
        // 45 章待下载 → 20/20/5 三批，批内逐章交付保序，
        // 进度事件逐章上报。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        let step = flow.on_response(200, &directory_body(45, 9001));
        let url = http_url(&step);
        let ids: Vec<&str> = url
            .split("item_ids=")
            .nth(1)
            .expect("batch url")
            .split('&')
            .next()
            .expect("item_ids value")
            .split(',')
            .collect();
        assert_eq!(ids.len(), CHAPTER_BATCH_SIZE);
        assert_eq!(ids[0], "9001");
        assert_eq!(ids[19], "9020");

        let batch1: Vec<u32> = (9001..=9020).collect();
        let step = flow.on_response(200, &batch_body(&batch1));
        assert_eq!(ready_indices(&step), (0..20).collect::<Vec<_>>());
        assert_eq!(progress_indices(&step), (0..20).collect::<Vec<_>>());
        assert!(http_url(&step).contains("item_ids=9021,9022"));
        assert!(http_url(&step).ends_with(",9040&book_id=111"));

        let batch2: Vec<u32> = (9021..=9040).collect();
        let step = flow.on_response(200, &batch_body(&batch2));
        assert_eq!(ready_indices(&step), (20..40).collect::<Vec<_>>());
        // 最后一批只有 5 章。
        assert!(http_url(&step).ends_with("item_ids=9041,9042,9043,9044,9045&book_id=111"));

        let step = flow.on_response(200, &batch_body(&[9041, 9042, 9043, 9044, 9045]));
        assert_eq!(ready_indices(&step), vec![40, 41, 42, 43, 44]);
        assert!(step
            .actions
            .iter()
            .all(|a| !matches!(a, UpdateAction::Http(_))));
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.chapters_downloaded, 45);
                assert_eq!(summary.per_book[0].downloaded_chapters.len(), 45);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_caps_download_at_100_chapters_per_book() {
        // 远端 1496 章、本地 0 章：单次只下前 100 章，
        // Checked.pending 与交付章数都封顶 100，再点更新续下。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "长篇", 0)]);
        let step = flow.on_response(200, &directory_body(1496, 9001));
        assert!(matches!(
            step.events[0],
            UpdateEvent::Checked {
                remote_latest: 1496,
                pending: 100,
                ..
            }
        ));
        let delivered = drive_batches_to_done(&mut flow, step);
        assert_eq!(delivered.len(), MAX_CHAPTERS_PER_UPDATE);
        assert_eq!(delivered[0], 0);
        assert_eq!(delivered[99], 99);
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.chapters_downloaded, 100);
                assert_eq!(summary.per_book[0].downloaded_chapters.len(), 100);
                assert_eq!(summary.per_book[0].downloaded_chapters[99], 99);
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_caps_existing_local_book_at_100_chapters() {
        // 已有本地 50 章、远端 300 章：普通更新单次只补
        // 100 章（第 51..150 章），与新书同一上限。
        let mut flow = update_flow();
        assert!(!flow.force_all());
        flow.start(vec![local_book("111", "长篇", 50)]);
        let step = flow.on_response(200, &directory_body(300, 9001));
        assert!(matches!(
            step.events[0],
            UpdateEvent::Checked {
                remote_latest: 300,
                pending: 100,
                ..
            }
        ));
        let delivered = drive_batches_to_done(&mut flow, step);
        assert_eq!(delivered, (50..150).collect::<Vec<_>>());
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.chapters_downloaded, 100);
                assert_eq!(summary.per_book[0].local_before, 50);
                assert_eq!(summary.per_book[0].remote_latest, Some(300));
            }
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_force_all_downloads_every_missing_chapter() {
        // 强制下载全部：本地 10 章、远端 260 章，一次下完
        // 缺失的 250 章，不受单次 100 章上限（仍分批走）。
        let mut flow = update_flow();
        flow.start_with_force_all(vec![local_book("111", "长篇", 10)], true);
        assert!(flow.force_all());
        let step = flow.on_response(200, &directory_body(260, 9001));
        assert!(matches!(
            step.events[0],
            UpdateEvent::Checked {
                remote_latest: 260,
                pending: 250,
                ..
            }
        ));
        let delivered = drive_batches_to_done(&mut flow, step);
        assert_eq!(delivered, (10..260).collect::<Vec<_>>());
        match flow.state() {
            UpdateState::Done(summary) => {
                assert_eq!(summary.chapters_downloaded, 250);
                assert_eq!(summary.per_book[0].downloaded_chapters.len(), 250);
                assert_eq!(summary.per_book[0].downloaded_chapters[249], 259);
            }
            other => panic!("expected Done, got {other:?}"),
        }
        // 下一轮普通 start 复位强制标记，重新守 100 上限。
        flow.start(vec![local_book("111", "长篇", 260)]);
        assert!(!flow.force_all());
    }

    #[test]
    fn update_batch_missing_chapter_falls_back_to_single() {
        // 批量响应缺中间一章：先交付缺章之前的，单拉缺章，
        // 补齐后缓冲的后续章按序交付，不重拉已到手的章。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(3, 9001));
        let step = flow.on_response(200, &batch_body(&[9001, 9003]));
        assert_eq!(ready_indices(&step), vec![0]);
        assert_eq!(progress_indices(&step), vec![0]);
        // 只单拉缺的 9002（带 book_id 的单章接口）。
        assert!(http_url(&step).ends_with("/api/v1/chapters/9002?book_id=111"));

        let step = flow.on_response(200, &chapter_body("第二章"));
        // 补齐章 + 缓冲的第三章同 step 按序交付，无新请求。
        assert_eq!(ready_indices(&step), vec![1, 2]);
        assert_eq!(progress_indices(&step), vec![1, 2]);
        assert!(matches!(flow.state(), UpdateState::Done(_)));
    }

    #[test]
    fn update_batch_whole_failure_falls_back_to_singles() {
        // 整批 500：本批逐章单拉；下一批仍先走批量接口。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(22, 9001));
        let step = flow.on_response(500, b"{}");
        assert!(ready_indices(&step).is_empty());
        assert!(http_url(&step).ends_with("/api/v1/chapters/9001?book_id=111"));
        // 单拉逐章推进到批尾（20 章）。
        let mut step = step;
        for i in 1..=20u32 {
            step = flow.on_response(200, &chapter_body(&alloc::format!("第{i}章")));
            assert_eq!(ready_indices(&step), vec![i - 1]);
        }
        // 下一批（剩 2 章）重新走批量，一次拿完。
        assert!(http_url(&step).ends_with("/api/v1/chapters/batch?item_ids=9021,9022&book_id=111"));
        let step = flow.on_response(200, &batch_body(&[9021, 9022]));
        assert_eq!(ready_indices(&step), vec![20, 21]);
        match flow.state() {
            UpdateState::Done(summary) => assert_eq!(summary.chapters_downloaded, 22),
            other => panic!("expected Done, got {other:?}"),
        }
    }

    #[test]
    fn update_batch_global_errors_do_not_fall_back() {
        // 401 是全局问题：直接进失败态，不浪费单拉回退；
        // retry 重发同一批（token 修好后能续）。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(2, 9001));
        let step = flow.on_response(401, b"{}");
        assert!(step.actions.is_empty());
        assert!(matches!(
            flow.state(),
            UpdateState::Failed {
                phase: UpdatePhase::Downloading,
                ..
            }
        ));
        let step = flow.retry();
        assert!(http_url(&step).ends_with("/api/v1/chapters/batch?item_ids=9001,9002&book_id=111"));
        flow.on_response(200, &batch_body(&[9001, 9002]));
        assert!(matches!(flow.state(), UpdateState::Done(_)));
    }

    #[test]
    fn update_failure_keeps_completed_and_retry_resumes_same_chapter() {
        // 整批业务失败转单拉：第一章单拉成功、第二章单拉
        // 失败 → 停住，已下载保留，retry 重拉第二章。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(2, 9001));
        let step = flow.on_response(200, br#"{"code":110,"message":"empty"}"#);
        assert!(http_url(&step).ends_with("/api/v1/chapters/9001?book_id=111"));
        flow.on_response(200, &chapter_body("第一章"));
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
        assert!(http_url(&step).ends_with("/api/v1/chapters/9002?book_id=111"));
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
    fn update_missing_chapter_single_failure_keeps_buffered() {
        // 缺章单拉失败：缓冲的后续章保留，retry 补齐缺章后
        // 缓冲章直接交付、不重下。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(3, 9001));
        flow.on_response(200, &batch_body(&[9001, 9003]));
        let step = flow.on_transport_error(String::from("连不上服务器"));
        assert!(step.actions.is_empty());
        match flow.state() {
            UpdateState::Failed { summary, .. } => {
                assert_eq!(summary.chapters_downloaded, 1);
            }
            other => panic!("expected Failed, got {other:?}"),
        }
        let step = flow.retry();
        assert!(http_url(&step).ends_with("/api/v1/chapters/9002?book_id=111"));
        let step = flow.on_response(200, &chapter_body("第二章"));
        assert_eq!(ready_indices(&step), vec![1, 2]);
        assert!(matches!(flow.state(), UpdateState::Done(_)));
    }

    #[test]
    fn update_batch_transport_failure_falls_back_to_single() {
        // 批量请求传输失败同样整批回退单拉；单拉再传输
        // 失败才进失败态。
        let mut flow = update_flow();
        flow.start(vec![local_book("111", "书一", 0)]);
        flow.on_response(200, &directory_body(1, 9001));
        let step = flow.on_transport_error(String::from("连不上服务器"));
        assert!(http_url(&step).ends_with("/api/v1/chapters/9001?book_id=111"));
        assert!(flow.state().is_running());
        let step = flow.on_transport_error(String::from("连不上服务器"));
        assert!(step.actions.is_empty());
        assert!(matches!(flow.state(), UpdateState::Failed { .. }));
        // retry 续单拉这一章。
        let step = flow.retry();
        assert!(http_url(&step).ends_with("/api/v1/chapters/9001?book_id=111"));
        flow.on_response(200, &chapter_body("第一章"));
        assert!(matches!(flow.state(), UpdateState::Done(_)));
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
        let step = flow.on_response(200, &directory_body(2, 9001));
        assert!(http_url(&step).ends_with("/api/v1/chapters/batch?item_ids=9001,9002&book_id=111"));
        // 批量请求在途时取消 → Cancelled，迟到响应忽略，
        // retry 重发同一批（不降级逐章单拉）。
        flow.cancel();
        assert!(matches!(flow.state(), UpdateState::Cancelled { .. }));
        assert!(flow.on_response(200, &batch_body(&[9001, 9002])).is_empty());
        let step = flow.retry();
        assert!(http_url(&step).ends_with("/api/v1/chapters/batch?item_ids=9001,9002&book_id=111"));
        let step = flow.on_response(200, &batch_body(&[9001, 9002]));
        assert_eq!(ready_indices(&step), vec![0, 1]);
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
