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

use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use reader_core::num_input::Rect;

use crate::api::{
    parse_progress_list, parse_progress_update_ack, parse_shelf, HttpRequest, ProgressUpdate,
    ShelfBook, SyncConfig, SyncError,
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
