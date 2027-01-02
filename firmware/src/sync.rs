//! 同步执行层：把 sync-client 的手动同步状态机接到
//! esp-idf-svc 的**阻塞** HTTP 客户端上。
//!
//! **未上板验证、未真实连服务**：本模块只通过 xtensa 目标
//! 编译 + clippy；真实 Wi-Fi 下连自托管服务、TLS、响应
//! 内层形状都还没有联调过（见 docs/sync-protocol.md
//! 未验证项）。不要把「编译通过」当成「同步能用」。
//!
//! ## 为什么阻塞、不用 async
//!
//! fanqie-api-collection 服务端是 tokio 异步生态，桌面
//! 运行时在 esp-idf 目标上用不了，设备端因此重写为同步
//! 阻塞客户端（只对 API 文档契约，不移植服务端代码）。
//! 同步是用户手动触发的短任务：串行发几个请求、等响应、
//! 更新状态，期间主循环停在同步屏显示进度即可，为它引
//! async 运行时不划算（与 wifi 模块不用 AsyncWifi 同理）。
//!
//! ## 省电口径
//!
//! 不自动联网：构造、进屏都不发请求；只有用户手动点
//! 「开始同步」/搜索/更新屏「同步更新·每本100章」或
//! 「强制下载全部」/读完提醒屏下载键才联网。搜索与一键
//! 更新在 Wi-Fi 未连接时用已保存凭证自动连（不扫描，
//! 见 wifi::WifiService::connect_saved_blocking），
//! 结束后断开本次自动连的连接省电；用户手动连的
//! 不断。账号「开始同步」仍要求已连接、只提示。
//! 下载策略（Maicy 2026-12-26）：普通更新每本单次
//! 最多 100 章（新书本地 0 章与已有本地章节同一上限），
//! 更新屏「强制下载全部」对书架全部书不受上限一次
//! 下完远端缺失；读完提醒屏两条下载路只针对当前书。
//! 一键更新正文走 UpdateFlow 的 chapters/batch 分批
//! （20 章/批、单章回退，状态机内部决定），固件只按
//! 动作驱动：Http 阻塞执行、ChapterReady 逐章落盘；
//! 一个 step 任一章落盘失败立刻停处理剩余动作并丢弃
//! 状态机，按书架 local_latest 重检，不留缺口。
//!
//! ## 凭据
//!
//! Bearer token **硬编码**在 [`SYNC_TOKEN`] 常量里
//! （Maicy 2026-12-25 定：自用、不对外、无其它程序，
//! token 鉴权不管了），不设输入 UI、不存 NVS；服务端
//! token 变了就改常量重编译。设备端只存自托管服务的
//! 服务器地址，**不存番茄账号 Cookie**——账号凭证只
//! 在服务端。token 绝不进日志（sync-client 的 Debug
//! 已脱敏，本层也不打 headers）。

use std::time::{Duration, Instant};

use embedded_svc::http::client::Client;
use embedded_svc::http::Headers as _;
use embedded_svc::http::Method;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection, FollowRedirectsPolicy};
use esp_idf_svc::io::Write as _;
use reader_core::shelf::{LocalBook, Shelf, ShelfAdd};
use sync_client::{
    merge_shelf_into_local, parse_chapter, parse_directory_info, HttpMethod, HttpRequest,
    OfflineCache, SearchHit, ShelfBook, SyncAction, SyncConfig, SyncFlow, SyncState, UpdateFlow,
    REQUEST_PACING_MS,
};
#[cfg(not(feature = "qemu"))]
use sync_client::{parse_search, ChapterContent, UpdateAction, UpdateEvent, UpdateState};

/// 自托管服务的 Bearer token，硬编码（Maicy 2026-12-25
/// 定：自用、不对外、无其它程序，token 鉴权不管了）。
/// 服务端 token 变了改这里即可、重编译生效；没有输入
/// UI，也不存 NVS。仓库里只放占位值，真实 token 不要
/// 提交进仓库——要用真实值时本地改、本地编译。
pub const SYNC_TOKEN: &str = "fqtest";
/// 单请求超时。目录/正文可能慢，15 秒；超时按传输失败
/// 停住等用户重试，不自动重试（省电+防风控）。
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// 响应体上限。目录可达数千章、书架 payload 不小，
/// chapters/batch 20 章一批约 100-300KB，4 MiB 封顶
/// 防畸形响应吃光 RAM；超限按传输失败处理。
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// 同步服务：状态机 + 离线缓存。
/// main 持有它；服务器地址真相源在 WifiService（已有
/// NVS `sync_srv`），地址变更后 main 调 `refresh_config`；
/// token 是硬编码常量 [`SYNC_TOKEN`]，不经这里流转。
pub struct SyncService {
    flow: SyncFlow,
    cache: OfflineCache,
    /// 本地书架（搜索加入的书 + 已下载章数），索引落 TF
    /// `/sdcard/shelf/index.txt`（FQSHELF/1，reader-core
    /// shelf 格式）；无卡时只在 RAM，画面明示未落盘。
    shelf: Shelf,
    /// TF 是否已挂载（main 传入；QEMU 恒 false 走 mock）。
    sd_mounted: bool,
    /// 书架提示行（无卡未落盘/索引损坏等）。
    shelf_notice: Option<String>,
    /// 最近一次搜索结果与关键词（结果屏数据源）。
    search_hits: Vec<SearchHit>,
    search_query: String,
    /// 一键更新状态机（失败后保留游标供重试续跑；
    /// 章节落盘失败时丢弃重建，避免跳过未落盘章）。
    update_flow: Option<UpdateFlow>,
    /// 更新屏横幅文案（阻塞执行期间靠回调刷屏，结束
    /// 后留在屏上展示汇总/失败）。
    update_headline: String,
    update_detail: String,
    update_failed: bool,
    /// 上一轮更新的强制口径与范围（None=书架全部书）：
    /// 失败后「重试更新」按原口径续跑；换口径点选则
    /// 新建状态机按当前书架重检。
    last_update_force_all: bool,
    last_update_only_book_id: Option<String>,
    /// Wi-Fi 前置失败、还没真正跑起来的更新参数：
    /// 「重试更新」优先按这组参数走（last_* 仍是上一
    /// 轮状态机的口径，续跑比对不能被它污染）。
    pending_update_params: Option<(bool, Option<String>)>,
    /// 同步屏提示行（未连 Wi-Fi 等本地拦截原因）。
    notice: Option<String>,
    /// 上次节流请求（account/补书名目录）开始时刻，
    /// pacing 1 秒口径。
    last_paced_at: Option<Instant>,
    /// TF 目录存在性缓存（见 DirCache）：100 章同书
    /// 下载不再逐章 create_dir_all 两个目录。
    dir_cache: DirCache,
    /// 书架索引有未落盘变更（下载批末写：整轮更新期间
    /// 只置脏、结束时 persist 一次；Maicy 2026-12-26
    /// 拍板，UI 全程提醒勿断电。断电丢整批 local_latest
    /// 推进，章节文件已落盘、重下覆盖不丢书）。
    shelf_index_dirty: bool,
    /// 用户点取消键（progress 回调返回 false 置位）。
    cancel_requested: bool,
}

impl SyncService {
    /// 构造：按当前服务器地址建配置（token 用硬编码
    /// [`SYNC_TOKEN`]）。不联网、不开射频。
    pub fn new(server_address: Option<&str>, sd_mounted: bool) -> Self {
        log::info!(
            "sync: server {} (manual sync only, no auto network)",
            server_address.unwrap_or("-")
        );
        let (shelf, shelf_notice) = load_shelf(sd_mounted);
        let mut service = Self {
            flow: SyncFlow::new(build_config(server_address)),
            cache: OfflineCache::default(),
            shelf,
            sd_mounted,
            shelf_notice,
            search_hits: Vec::new(),
            search_query: String::new(),
            update_flow: None,
            update_headline: String::from("一键更新"),
            update_detail: String::from("同步更新每本最多100章，或强制下载全部"),
            update_failed: false,
            last_update_force_all: false,
            last_update_only_book_id: None,
            pending_update_params: None,
            notice: None,
            last_paced_at: None,
            dir_cache: DirCache::default(),
            shelf_index_dirty: false,
            cancel_requested: false,
        };
        // 开机扫描 TF 卡直接拷入的 .txt 本地书并导入书架
        // （根目录/books/book，见 reader-core local_import）。
        service.scan_and_import_local_books();
        #[cfg(feature = "qemu")]
        {
            // QEMU 无 Wi-Fi：开机跑一遍板载直连 mock 全链
            // （签名->搜索->目录->正文解密）自检，日志为据。
            match direct::qemu_mock_direct_chain("十日终焉") {
                Ok(hits) => log::info!("direct: qemu selftest ok hits={}", hits.len()),
                Err(e) => log::error!("direct: qemu selftest FAILED: {e}"),
            }
        }
        service
    }

    /// 扫描 TF 卡本地 TXT 并导入书架（开机 + 进书架时调用，
    /// 新拷的书不用重启）。已导入的按稳定 id 跳过；导入
    /// 结果写 shelf_notice 上屏明示。无卡/QEMU 直接返回。
    pub fn scan_and_import_local_books(&mut self) {
        #[cfg(feature = "qemu")]
        {
            // QEMU 无 TF，走 mock 书架。引用 encoding_rs
            // 免 qemu 组合报 unused dependency。
            let _ = encoding_rs::UTF_8;
        }
        #[cfg(not(feature = "qemu"))]
        {
            if !self.sd_mounted {
                return;
            }
            let candidates = scan_local_txt_candidates();
            let existing: Vec<&str> = self
                .shelf
                .books()
                .iter()
                .map(|b| b.book_id.as_str())
                .collect();
            let planned = reader_core::local_import::plan_import(&candidates, &existing);
            if planned.is_empty() {
                return;
            }
            log::info!("sync: local txt import planned {} books", planned.len());
            let mut imported = 0usize;
            let mut failed = 0usize;
            for candidate in &planned {
                match import_local_txt(candidate) {
                    Ok(book) => {
                        log::info!(
                            "sync: imported local book title={} chapters={}",
                            book.title,
                            book.local_latest_chapter
                        );
                        if self.shelf.add(book) == ShelfAdd::Added {
                            imported += 1;
                        }
                    }
                    Err(message) => {
                        log::warn!(
                            "sync: import local txt {}/{} failed: {message}",
                            candidate.dir,
                            candidate.file_name
                        );
                        failed += 1;
                    }
                }
            }
            if imported > 0 {
                self.persist_shelf();
            }
            self.shelf_notice = Some(match (imported, failed) {
                (n, 0) => format!("已导入本地书 {n} 本"),
                (0, f) => format!("本地书导入失败 {f} 本，检查文件"),
                (n, f) => format!("已导入本地书 {n} 本，{f} 本失败"),
            });
        }
    }

    #[cfg_attr(feature = "qemu", allow(dead_code))]
    pub fn sd_mounted(&self) -> bool {
        self.sd_mounted
    }

    pub fn state(&self) -> &SyncState {
        self.flow.state()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 外部本地拦截原因上屏（同步屏点「服务器地址」但
    /// Wi-Fi 服务不可用等）：与 start_sync 的拦截共用
    /// 同一 notice，同步屏横幅统一显示，不只进日志。
    pub fn set_notice(&mut self, message: &str) {
        self.notice = Some(String::from(message));
    }

    /// 进同步屏时清掉上一轮拦截提示，避免旧原因冒充
    /// 本轮结果；本轮点按产生的提示照常显示。
    pub fn clear_notice(&mut self) {
        self.notice = None;
    }

    /// 离线缓存只读视图（书架 UI 接入时用）。
    /// TODO: 书架 UI 接入后去掉 allow。
    #[allow(dead_code)]
    pub fn cache(&self) -> &OfflineCache {
        &self.cache
    }

    /// 服务器地址变更后重建配置（地址真相源在 WifiService）。
    pub fn refresh_config(&mut self, server_address: Option<&str>) {
        let config = build_config(server_address);
        if !self.flow.set_config(config.clone()) {
            log::warn!("sync: config change ignored while sync running");
        }
        if let Some(update) = self.update_flow.as_mut() {
            if !update.set_config(config) {
                log::warn!("sync: update config change ignored while updating");
            }
        }
    }

    // ---- 手动同步 ----

    /// 用户点「开始同步」。`wifi_connected` 由 main 从
    /// WifiService 传入：未连接只提示、不自动联网。
    /// 本调用阻塞执行完整同步（串行请求+pacing），返回时
    /// 状态已是 Done/Failed；同步屏靠状态横幅展示结果。
    /// TODO(上板验证): 阻塞期间触摸无响应，实机若觉得
    /// 卡，改成逐请求步进并在请求间刷屏/查取消。
    pub fn start_sync(&mut self, wifi_connected: bool) {
        if !wifi_connected {
            self.notice = Some(String::from("请先连接 Wi-Fi 再同步"));
            log::info!("sync: start refused, wifi not connected (no auto network)");
            return;
        }
        // 前置校验只剩服务器地址（token 硬编码恒有值）：
        // 地址未设/不合法时配置为空，这里拦下给准确提示，
        // 不进状态机（其无配置文案还提 Token）。
        if self.flow.config().is_none() {
            self.notice = Some(String::from("请先设置服务器地址"));
            log::info!("sync: start refused, server address unset");
            return;
        }
        self.notice = None;
        let local: Vec<_> = self.cache.progress.values().cloned().collect();
        // 本地已知书名（本地索引已补齐的 + 离线缓存）先填
        // 账号书架空缺：补齐过一次的书不再重复查目录。
        let mut known: Vec<ShelfBook> = self.shelf.books().iter().map(ShelfBook::from).collect();
        known.extend(self.cache.shelf.iter().cloned());
        let mut actions = self.flow.start_with_known(local, known);
        while let Some(action) = actions.pop() {
            let SyncAction::Http(request) = action;
            actions = self.execute(request);
        }
        self.apply_done_summary();
        log::info!("sync: finished state={}", self.flow.state().message());
    }

    /// 执行一个请求并把结果喂回状态机，返回下一步动作。
    fn execute(&mut self, request: HttpRequest) -> Vec<SyncAction> {
        if request.paced {
            self.wait_pacing();
            self.last_paced_at = Some(Instant::now());
        }
        // 日志只打方法与路径尾段，不打 headers（token）。
        log::info!(
            "sync: {:?} {} account={}",
            request.method,
            request.url.rsplit('/').next().unwrap_or("-"),
            request.account
        );
        match execute_http(&request) {
            Ok((status, body)) => self.flow.on_response(status, &body),
            Err(message) => {
                log::warn!("sync: transport error: {message}");
                self.flow.on_transport_error(message)
            }
        }
    }

    /// 节流请求 pacing：距上次节流请求开始至少 1 秒
    /// （account 服务端口径超限 429；补书名逐本查目录
    /// 同口径防连打）。阻塞等待——同步本就是阻塞任务。
    fn wait_pacing(&self) {
        if let Some(last) = self.last_paced_at {
            let elapsed = last.elapsed();
            let pacing = Duration::from_millis(u64::from(REQUEST_PACING_MS));
            if elapsed < pacing {
                std::thread::sleep(pacing - elapsed);
            }
        }
    }

    /// Done 时把汇总落进离线缓存并并入本地书架：缓存
    /// 书架整体替换、账号书架（含补齐的书名）合并进本地
    /// 书架索引落盘、采用服务端进度（本地胜的进度
    /// 原样保留，不做进度写回、dirty 不清）。
    /// 失败不改缓存（状态机保证失败时不交付汇总）。
    fn apply_done_summary(&mut self) {
        let SyncState::Done(summary) = self.flow.state().clone() else {
            return;
        };
        // 账号书架 → 本地书架：新书加入、已有书补书名/
        // 作者并刷新远端章数，不动本地下载进度、不删本地
        // 独有书；有变化就回写 TF 索引，补齐的书名由此
        // 持久化（无卡时 persist_shelf 画面明示未落盘）。
        let stats = merge_shelf_into_local(&mut self.shelf, &summary.shelf);
        if stats.changed {
            log::info!(
                "sync: shelf merged added={} titles_filled={} enriched={} missing={}",
                stats.added,
                stats.titles_filled,
                summary.titles_enriched,
                summary.titles_missing
            );
            self.persist_shelf();
        }
        self.cache.shelf = summary.shelf;
        for adopted in summary.adopted {
            self.cache.progress.insert(adopted.book_id.clone(), adopted);
        }
        // TODO: 缓存落盘（TF 卡 JSON，OfflineCache::to_json
        // 已备好）随书库 UI 一起接；现在只在 RAM，重启丢失
        // 书架/进度缓存，本地阅读进度真相源仍是 bookmark。
    }

    // ---- 按需拉目录/正文（阅读 UI 接入时调用）----

    /// 手动拉一本书的目录进缓存。阻塞执行；未连 Wi-Fi
    /// 由调用方先拦（同 start_sync 口径）。
    /// TODO: 书架/目录 UI 接入后去掉 allow。
    #[allow(dead_code)]
    pub fn fetch_directory(&mut self, book_id: &str) -> std::result::Result<usize, String> {
        let config = self.config_or_err()?;
        let request = config.directory_request(book_id).map_err(|e| e.message())?;
        if request.paced {
            self.wait_pacing();
            self.last_paced_at = Some(Instant::now());
        }
        let (status, body) = execute_http(&request)?;
        let directory = parse_directory_info(status, &body).map_err(|e| e.message())?;
        // 同一次目录请求顺带补齐本地缺失的书名/作者并落盘。
        if let Some(info) = &directory.book_info {
            let id_ok = info.book_id.as_deref().is_none_or(|id| id == book_id);
            if id_ok
                && self.shelf.fill_missing_metadata(
                    book_id,
                    info.title.as_deref(),
                    info.author.as_deref(),
                    info.word_count,
                    Some(directory.chapters.len() as u64),
                )
            {
                self.persist_shelf();
            }
        }
        let count = directory.chapters.len();
        self.cache
            .directories
            .insert(String::from(book_id), directory.chapters);
        Ok(count)
    }

    /// 手动拉一章正文进离线缓存（已缓存直接返回 true）。
    /// TODO: 阅读 UI 接入后去掉 allow。
    #[allow(dead_code)]
    pub fn fetch_chapter(
        &mut self,
        book_id: &str,
        item_id: &str,
    ) -> std::result::Result<bool, String> {
        if self.cache.has_chapter(book_id, item_id) {
            return Ok(true);
        }
        let config = self.config_or_err()?;
        let request = config
            .chapter_request(book_id, item_id)
            .map_err(|e| e.message())?;
        let (status, body) = execute_http(&request)?;
        let chapter = parse_chapter(status, &body, book_id, item_id).map_err(|e| e.message())?;
        Ok(self.cache.put_chapter(chapter))
    }

    // ---- 本地书架 / 搜索 / 一键更新 ----

    pub fn shelf_books(&self) -> &[LocalBook] {
        self.shelf.books()
    }

    /// 删书（长按书行+二次确认后调用）：移出书架并落盘索引。
    /// 章节文件保留在卡上（重加同书可复用），只删书架条目。
    pub fn delete_book(&mut self, book_id: &str) -> bool {
        if self.shelf.remove(book_id).is_none() {
            return false;
        }
        self.persist_shelf();
        true
    }

    pub fn shelf_notice(&self) -> Option<&str> {
        self.shelf_notice.as_deref()
    }

    /// 读一章本地正文（阅读页打开/跨章翻页时调用）。
    /// 返回存储格式原文（标题行+空行+段落），标题拆分与
    /// 分页在 reader-core。无卡/无此章文件/读失败都返回
    /// 给用户看的中文原因，调用方原样上屏，不静默失败。
    /// QEMU 无 TF：返回 mock 章节（与 mock 书架章数一致，
    /// 超出本地章数同样报无此章）。
    #[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
    pub fn load_local_chapter(&self, book_id: &str, chapter_index: u32) -> Result<String, String> {
        #[cfg(feature = "qemu")]
        {
            return mock_chapter_text(book_id, chapter_index)
                .ok_or_else(|| format!("本地无第 {} 章（mock），先同步更新", chapter_index + 1));
        }
        #[cfg(not(feature = "qemu"))]
        {
            if !self.sd_mounted {
                return Err(String::from("无 TF 卡，本地章节不可用"));
            }
            // book_id 来自书架索引文件（可被手改）：拼路径前
            // 必须验形状（远端纯数字 / 本地 local-<hex>），
            // 防 ../ 穿越到卡上别处。
            let valid_id = !book_id.is_empty()
                && (book_id.bytes().all(|b| b.is_ascii_digit())
                    || (reader_core::local_import::is_local_book_id(book_id)
                        && book_id[reader_core::local_import::LOCAL_ID_PREFIX.len()..]
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit())));
            if !valid_id {
                return Err(String::from("书籍编号不合法，无法打开本地章节"));
            }
            let path = format!("{BOOKS_DIR}/{book_id}/{chapter_index}.txt");
            match std::fs::read(&path) {
                Ok(bytes) => {
                    // 单章正文正常几 KB；封顶防坏文件吃光 RAM。
                    const MAX_CHAPTER_BYTES: usize = 2 * 1024 * 1024;
                    if bytes.len() > MAX_CHAPTER_BYTES {
                        log::warn!(
                            "sync: chapter file {path} too large ({} bytes)",
                            bytes.len()
                        );
                        return Err(String::from("章节文件过大，无法打开"));
                    }
                    // 本层写入时是 UTF-8：from_utf8 移动
                    // 零拷贝（旧 lossy+into_owned 整章再拷
                    // 一份）；手拷文件若有坏字节才走 lossy
                    // 替换显示，不让整章打不开，输出与旧
                    // 路径逐字节一致。
                    Ok(match String::from_utf8(bytes) {
                        Ok(text) => text,
                        Err(e) => String::from_utf8_lossy(e.as_bytes()).into_owned(),
                    })
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(format!(
                    "本地无第 {} 章文件，先同步更新下载",
                    chapter_index + 1
                )),
                Err(e) => {
                    log::warn!("sync: read chapter {path} failed: {e}");
                    Err(String::from("章节读取失败，请检查 TF 卡"))
                }
            }
        }
    }

    pub fn search_hits(&self) -> &[SearchHit] {
        &self.search_hits
    }

    pub fn search_query(&self) -> &str {
        &self.search_query
    }

    pub fn update_headline(&self) -> &str {
        &self.update_headline
    }

    pub fn update_detail(&self) -> &str {
        &self.update_detail
    }

    pub fn update_failed(&self) -> bool {
        self.update_failed
    }

    /// 更新屏选择态横幅细节：书架本地/远端章数汇总
    /// （远端未知单独计数，不拿未知当 0 章吓人）。
    pub fn update_choice_detail(&self) -> String {
        let books = self.shelf.books();
        let local: u64 = books
            .iter()
            .map(|b| u64::from(b.local_latest_chapter))
            .sum();
        let remote: u64 = books
            .iter()
            .filter_map(|b| b.remote_latest_chapter)
            .map(u64::from)
            .sum();
        let unknown = books
            .iter()
            .filter(|b| b.remote_latest_chapter.is_none())
            .count();
        if unknown > 0 {
            format!(
                "书架 {} 本 · 本地 {} 章 / 远端 {} 章（{} 本远端未知）",
                books.len(),
                local,
                remote,
                unknown
            )
        } else {
            format!(
                "书架 {} 本 · 本地 {} 章 / 远端 {} 章",
                books.len(),
                local,
                remote
            )
        }
    }

    /// 上一轮更新参数（force_all, 只更新哪本）：失败后
    /// 「重试更新」原样传回 [`Self::run_update`] 续跑。
    pub fn update_retry_params(&self) -> (bool, Option<String>) {
        if let Some((force_all, only_book_id)) = &self.pending_update_params {
            return (*force_all, only_book_id.clone());
        }
        (
            self.last_update_force_all,
            self.last_update_only_book_id.clone(),
        )
    }

    /// 记录一次还没跑起来的更新尝试（Wi-Fi 自动连接
    /// 失败）：更新屏「重试更新」按这组参数重走，
    /// 不拿上一轮的范围/强制口径顶替。
    pub fn note_update_attempt(&mut self, force_all: bool, only_book_id: Option<&str>) {
        self.pending_update_params = Some((force_all, only_book_id.map(String::from)));
    }

    /// 搜索小说（阻塞执行一个请求）。调用方负责先连
    /// Wi-Fi（已存凭证自动连）与事后断开省电；本方法
    /// 只发请求+解析，结果存 search_hits 供结果屏画。
    /// QEMU 无射频：注入 mock 结果并在文案注明。
    #[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
    pub fn search(&mut self, query: &str) -> Result<usize, String> {
        #[cfg(feature = "qemu")]
        {
            // QEMU 无 Wi-Fi：mock 传输跑板载直连全链
            // （签名->搜索->目录->正文解密），结果进结果屏。
            self.search_query = String::from(query);
            self.search_hits = direct::qemu_mock_direct_chain(query)?;
            log::info!(
                "sync: qemu direct mock chain -> {} hits",
                self.search_hits.len()
            );
            return Ok(self.search_hits.len());
        }
        #[cfg(not(feature = "qemu"))]
        {
            log::info!("sync: search query_chars={}", query.chars().count());
            let hits = match self.flow.config().cloned() {
                Some(config) => {
                    let request = config.search_request(query).map_err(|e| e.message())?;
                    let (status, body) = execute_http(&request)?;
                    parse_search(status, &body).map_err(|e| e.message())?
                }
                // 无同步服务器地址 = 板载直连模式。
                None => direct::search_direct(query)?,
            };
            self.search_query = String::from(query);
            self.search_hits = hits;
            log::info!("sync: search -> {} hits", self.search_hits.len());
            Ok(self.search_hits.len())
        }
    }

    /// 点搜索结果一键加入本地书架并落盘索引。
    /// 返回给用户看的提示文案。无卡时只进 RAM 书架，
    /// 文案明示未落盘（重启丢失）。
    pub fn add_search_hit(&mut self, index: usize) -> String {
        let Some(hit) = self.search_hits.get(index).cloned() else {
            return String::from("结果已失效，请重新搜索");
        };
        match self.shelf.add(hit.to_local_book()) {
            ShelfAdd::Added => {
                if self.persist_shelf() {
                    format!("已加入书架：《{}》", hit.title)
                } else {
                    format!("已加入书架（未落盘）：《{}》", hit.title)
                }
            }
            ShelfAdd::Duplicate => format!("已在书架：《{}》", hit.title),
            ShelfAdd::Invalid => String::from("书籍编号不合法，未加入"),
        }
    }

    /// 书架索引落盘 `/sdcard/shelf/index.txt`。
    /// 无卡/写失败返回 false（调用方画面提示未落盘）。
    fn persist_shelf(&mut self) -> bool {
        if !self.sd_mounted {
            self.shelf_notice = Some(String::from("无 TF 卡：书架只在内存，未落盘"));
            return false;
        }
        match write_shelf_index(&self.shelf, &mut self.dir_cache) {
            Ok(()) => {
                self.shelf_index_dirty = false;
                if self.shelf_notice.as_deref() == Some("无 TF 卡：书架只在内存，未落盘")
                {
                    self.shelf_notice = None;
                }
                true
            }
            Err(e) => {
                // 写失败失效目录缓存：目录被外部删掉等
                // 情况下，下次重试会重新 create_dir_all
                // 自愈，而不是拿着过期缓存一直失败。
                self.dir_cache.invalidate();
                log::error!("sync: persist shelf index failed: {e}");
                self.shelf_notice = Some(String::from("书架索引落盘失败，未保存"));
                false
            }
        }
    }

    /// 一键更新（阻塞执行）：逐本检测目录 → 逐章下载
    /// 本地缺失尾部 → 正文落盘 TF
    /// `/sdcard/books/<book_id>/<chapter_index>.txt`，
    /// 每章推进 local_latest、索引整轮批末回写一次
    /// （失败/中断也批末写保续跑；断电丢整批推进、
    /// 章节重下覆盖不丢书，UI 全程提醒勿断电）。`progress(headline,
    /// detail)` 在每个 UpdateEvent 时回调，调用方刷屏。
    /// 调用方负责 Wi-Fi 自动连与事后断开省电。
    /// `force_all` 强制下载全部（不受每本单次 100 章
    /// 上限）；`only_book_id` 只更新一本（读完提醒屏
    /// 两条下载路），None 为书架全部书（更新屏两键）。
    /// QEMU：mock 假进度演示（注明 mock，不联网不落盘）。
    pub fn run_update(
        &mut self,
        progress: &mut dyn FnMut(&str, &str) -> bool,
        force_all: bool,
        only_book_id: Option<&str>,
    ) {
        // 真正跑起来了：待重试参数作废。last_* 由
        // real/mock 在判定完续跑口径后写入（real 要先
        // 拿旧值比对是否同口径续跑）。
        self.pending_update_params = None;
        self.cancel_requested = false;
        log::info!(
            "sync: update start force_all={force_all} only_book={}",
            only_book_id.unwrap_or("-")
        );
        #[cfg(feature = "qemu")]
        {
            self.run_update_mock(progress, force_all, only_book_id);
        }
        #[cfg(not(feature = "qemu"))]
        {
            self.run_update_real(progress, force_all, only_book_id);
        }
    }

    #[cfg(not(feature = "qemu"))]
    fn run_update_real(
        &mut self,
        progress: &mut dyn FnMut(&str, &str) -> bool,
        force_all: bool,
        only_book_id: Option<&str>,
    ) {
        // 本地导入书没有远端目录，联网更新一律跳过；
        // 书架只有本地书时明示，不白连 Wi-Fi。
        if self.shelf.books().iter().all(|b| b.is_local_import()) {
            let detail = if self.shelf.is_empty() {
                "先搜索加入书籍，再同步更新"
            } else {
                "书架只有本地书，无需联网更新"
            };
            self.set_update("无可更新的书", detail, true, progress);
            return;
        }
        if self.flow.config().is_none() {
            self.set_update(
                "未设置服务器",
                "请先在设置里填同步服务器地址",
                true,
                progress,
            );
            return;
        }
        // 失败/取消后同口径（force_all 与范围都一致）保留
        // 同一状态机重试续跑；换口径/首次/已完成则新建，
        // 按当前书架快照重新检测（已下载章节在书架里，
        // 不重下）。last_* 还是上一轮参数，先比对再覆盖。
        let resumable = self.update_flow.as_ref().is_some_and(|flow| {
            matches!(
                flow.state(),
                UpdateState::Failed { .. } | UpdateState::Cancelled { .. }
            ) && flow.force_all() == force_all
        }) && self.last_update_only_book_id.as_deref() == only_book_id;
        self.last_update_force_all = force_all;
        self.last_update_only_book_id = only_book_id.map(String::from);
        if !resumable {
            self.update_flow = Some(UpdateFlow::new(self.flow.config().cloned()));
        }
        let mut flow = self.update_flow.take().expect("update flow present");
        let books: Vec<LocalBook> = self
            .shelf
            .books()
            .iter()
            .filter(|b| !b.is_local_import())
            .filter(|b| only_book_id.is_none_or(|id| b.book_id == id))
            .cloned()
            .collect();
        let mut step = if resumable {
            flow.retry()
        } else {
            flow.start_with_force_all(books, force_all)
        };
        let mut persist_failed: Option<String> = None;
        loop {
            for event in &step.events {
                self.apply_update_event(event);
                let (headline, detail) = describe_update_event(event);
                self.set_update(&headline, &detail, false, progress);
            }
            if self.cancel_requested {
                flow.cancel();
                break;
            }
            let mut next = None;
            for action in step.actions {
                match action {
                    UpdateAction::Http(request) => {
                        // 目录检测请求节流（逐本查目录间隔
                        // ≥1s）；正文批量/单章不节流。
                        if request.paced {
                            self.wait_pacing();
                            self.last_paced_at = Some(Instant::now());
                        }
                        log::info!(
                            "sync: update {:?} {}",
                            request.method,
                            request.url.rsplit('/').next().unwrap_or("-")
                        );
                        next = Some(match execute_http(&request) {
                            Ok((status, body)) => flow.on_response(status, &body),
                            Err(message) => {
                                log::warn!("sync: update transport error: {message}");
                                flow.on_transport_error(message)
                            }
                        });
                    }
                    UpdateAction::ChapterReady {
                        book_id,
                        chapter_index,
                        content,
                    } => {
                        if let Err(message) = self.store_chapter(&book_id, chapter_index, &content)
                        {
                            // 批量 step 可含至多 20 条
                            // ChapterReady + 末尾一条 Http：
                            // 任一章落盘失败立刻停处理本
                            // step 剩余动作（不存后续章、
                            // 不发末尾请求），否则 local_latest
                            // 连续计数会出现缺口。状态机随
                            // 后丢弃，下次按书架 local_latest
                            // 重新检测补齐。
                            persist_failed = Some(message);
                            break;
                        }
                    }
                }
            }
            if persist_failed.is_some() {
                // 章节没落盘却已被状态机记为完成：丢弃
                // 状态机，下次按书架 local_latest 重新
                // 检测下载，绝不跳过未落盘章留缺口。
                flow.cancel();
                break;
            }
            match next {
                Some(next_step) => step = next_step,
                None => break,
            }
        }
        if let Some(message) = persist_failed {
            self.update_flow = None;
            // 已落盘章节的推进批末写一次，保重试续跑
            // 不重下；索引写失败则明示。
            let message = if self.flush_index_batch() {
                message
            } else {
                format!("{message}；书架索引回写失败，可重试")
            };
            self.set_update("更新中断", &message, true, progress);
            return;
        }
        // 批末写：整轮只写这一次索引。失败不冒充成功：
        // Done 也降级为失败提示（章节已落盘，重试按旧
        // 索引重下覆盖，不丢书）。
        let index_ok = self.flush_index_batch();
        match flow.state() {
            UpdateState::Done(summary) => {
                let detail = format!(
                    "检测 {} 本，{} 本有新章节，共下载 {} 章{}",
                    summary.books_checked,
                    summary.books_updated,
                    summary.chapters_downloaded,
                    if self.sd_mounted {
                        ""
                    } else {
                        "（无卡未落盘）"
                    }
                );
                if index_ok {
                    self.set_update("更新完成", &detail, false, progress);
                } else {
                    self.set_update(
                        "更新完成但索引未保存",
                        &format!("{detail}；书架索引回写失败，点重试"),
                        true,
                        progress,
                    );
                }
            }
            UpdateState::Failed {
                message, summary, ..
            } => {
                let detail = format!(
                    "{}（已下载 {} 章，点重试续跑）",
                    message, summary.chapters_downloaded
                );
                self.set_update("更新失败", &detail, true, progress);
            }
            UpdateState::Cancelled { summary } => {
                let detail = format!("已下载 {} 章，点重试继续", summary.chapters_downloaded);
                self.set_update("已取消", &detail, true, progress);
            }
            _ => {}
        }
        self.update_flow = Some(flow);
        log::info!(
            "sync: update finished headline={} detail={}",
            self.update_headline,
            self.update_detail
        );
    }

    /// UpdateEvent 落到本地书架：检测结果回写远端章数
    /// 只置脏，索引整轮批末写一次（勿断电提醒见 UI）。
    #[cfg(not(feature = "qemu"))]
    fn apply_update_event(&mut self, event: &UpdateEvent) {
        match event {
            UpdateEvent::TitleEnriched {
                book_id,
                title,
                author,
                chapter_count,
            } => {
                // 目录补齐的书名/作者写回本地书架并落盘
                // 索引，下次同步/更新不再重复查。
                if self.shelf.fill_missing_metadata(
                    book_id,
                    Some(title.as_str()),
                    author.as_deref(),
                    None,
                    *chapter_count,
                ) {
                    self.shelf_index_dirty = true;
                }
            }
            UpdateEvent::Checked {
                book_id,
                remote_latest,
                ..
            } => {
                self.shelf.set_remote_latest(book_id, *remote_latest);
                self.shelf_index_dirty = true;
            }
            UpdateEvent::BookDone {
                book_id,
                remote_latest,
                ..
            } => {
                self.shelf.set_remote_latest(book_id, *remote_latest);
                self.shelf_index_dirty = true;
            }
            _ => {}
        }
    }

    /// 批末写索引：整轮更新结束（成功/失败/中断）调用
    /// 一次。无脏/无卡返回 true（无卡画面已明示未落盘）。
    #[cfg(not(feature = "qemu"))]
    fn flush_index_batch(&mut self) -> bool {
        if !self.shelf_index_dirty || !self.sd_mounted {
            self.shelf_index_dirty = false;
            return true;
        }
        self.persist_shelf()
    }

    /// 一章正文落盘并推进 local_latest（索引只置脏、
    /// 整轮批末写一次）。
    /// 无卡时只推进 RAM 书架（画面已注明未落盘）；
    /// 有卡写失败返回 Err，调用方中断更新保完整性。
    #[cfg(not(feature = "qemu"))]
    fn store_chapter(
        &mut self,
        book_id: &str,
        chapter_index: u32,
        content: &ChapterContent,
    ) -> Result<(), String> {
        if self.sd_mounted {
            if let Err(e) = write_chapter_file(book_id, chapter_index, content, &mut self.dir_cache)
            {
                self.dir_cache.invalidate();
                return Err(format!("章节落盘失败：{e}（已下载章节保留，可重试）"));
            }
        }
        self.shelf.mark_downloaded(book_id, chapter_index + 1);
        self.shelf_index_dirty = true;
        Ok(())
    }

    /// 外部设置更新屏文案（Wi-Fi 连接失败等前置错误）。
    pub fn set_update_message(&mut self, headline: &str, detail: &str, failed: bool) {
        self.update_headline = String::from(headline);
        self.update_detail = String::from(detail);
        self.update_failed = failed;
    }

    fn set_update(
        &mut self,
        headline: &str,
        detail: &str,
        failed: bool,
        progress: &mut dyn FnMut(&str, &str) -> bool,
    ) {
        self.update_headline = String::from(headline);
        self.update_detail = String::from(detail);
        self.update_failed = failed;
        if !progress(headline, detail) {
            self.cancel_requested = true;
        }
    }

    /// QEMU mock 一键更新：假书架逐章假进度，逐步
    /// 回调刷屏并短暂停顿，让串口注入能截到进度屏。
    /// 下载策略与真机同口径：普通更新每本最多 100 章、
    /// force_all 不截断、only_book_id 只更新一本。
    /// 文案全程注明 mock，不联网、不落盘。
    #[cfg(feature = "qemu")]
    fn run_update_mock(
        &mut self,
        progress: &mut dyn FnMut(&str, &str) -> bool,
        force_all: bool,
        only_book_id: Option<&str>,
    ) {
        self.last_update_force_all = force_all;
        self.last_update_only_book_id = only_book_id.map(String::from);
        let books: Vec<(String, String, u32, u32)> = self
            .shelf
            .books()
            .iter()
            .filter(|b| only_book_id.is_none_or(|id| b.book_id == id))
            .map(|b| {
                (
                    b.book_id.clone(),
                    b.title.clone(),
                    b.local_latest_chapter,
                    b.remote_latest_chapter.unwrap_or(b.local_latest_chapter),
                )
            })
            .collect();
        let mut downloaded = 0usize;
        let mut updated_books = 0usize;
        for (pos, (book_id, title, local, remote)) in books.iter().enumerate() {
            self.set_update(
                "更新中（mock）",
                &format!("检测（{}/{}）：《{}》…", pos + 1, books.len(), title),
                false,
                progress,
            );
            std::thread::sleep(Duration::from_millis(600));
            // 与真机口径一致：普通更新每本单次最多下
            // 100 章（MAX_CHAPTERS_PER_UPDATE），强制
            // 下载全部不截断；mock 进度按每 10 章一报
            // 快进演示，不逐章等。
            let missing = remote.saturating_sub(*local);
            let pending = if force_all {
                missing
            } else {
                missing.min(sync_client::MAX_CHAPTERS_PER_UPDATE as u32)
            };
            self.set_update(
                "更新中（mock）",
                &format!(
                    "《{}》本地 {} 章 / 远端 {} 章，待下载 {} 章",
                    title, local, remote, pending
                ),
                false,
                progress,
            );
            std::thread::sleep(Duration::from_millis(400));
            if pending > 0 {
                updated_books += 1;
            }
            let mut done = 0u32;
            while done < pending {
                let prev = done;
                done = (done + 10).min(pending);
                downloaded += (done - prev) as usize;
                self.set_update(
                    "更新中（mock）",
                    &format!(
                        "《{}》第 {} / {} 章（本次 {}/{}）",
                        title,
                        local + done,
                        remote,
                        done,
                        pending
                    ),
                    false,
                    progress,
                );
                std::thread::sleep(Duration::from_millis(250));
            }
            // mock 推进 RAM 书架章数，书架屏能看到变化。
            self.shelf.mark_downloaded(book_id, local + pending);
        }
        self.set_update(
            "更新完成（mock）",
            &format!(
                "检测 {} 本，{} 本有新章节，共下载 {} 章（mock 未落盘）",
                books.len(),
                updated_books,
                downloaded
            ),
            false,
            progress,
        );
    }

    fn config_or_err(&self) -> std::result::Result<SyncConfig, String> {
        self.flow
            .config()
            .cloned()
            .ok_or_else(|| String::from("请先设置服务器地址"))
    }
}

/// 按服务器地址建配置，token 恒用硬编码 [`SYNC_TOKEN`]。
/// 地址未设或不合法返回 None（同步前置校验据此拦截）。
fn build_config(server_address: Option<&str>) -> Option<SyncConfig> {
    let address = server_address?;
    match SyncConfig::new(address, SYNC_TOKEN) {
        Ok(config) => Some(config),
        Err(e) => {
            log::warn!("sync: stored config invalid: {}", e.message());
            None
        }
    }
}

/// 阻塞执行一个 HTTP 请求，返回 (状态码, 响应体)。
/// 传输失败归类成用户文案；细节进日志（不含 headers）。
fn execute_http(request: &HttpRequest) -> std::result::Result<(u16, Vec<u8>), String> {
    let connection = EspHttpConnection::new(&Configuration {
        timeout: Some(HTTP_TIMEOUT),
        // API 不应重定向；跟随重定向会把 Authorization
        // 带去别处，关掉并把 3xx 当错误状态上报。
        follow_redirects_policy: FollowRedirectsPolicy::FollowNone,
        buffer_size: Some(4096),
        ..Default::default()
    })
    .map_err(|e| {
        log::warn!("sync: http client init failed: {e:?}");
        String::from("网络初始化失败")
    })?;
    let mut client = Client::wrap(connection);
    let headers: Vec<(&str, &str)> = request
        .headers
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let method = match request.method {
        HttpMethod::Get => Method::Get,
        HttpMethod::Post => Method::Post,
    };
    let mut req = client
        .request(method, &request.url, &headers)
        .map_err(|e| {
            log::warn!("sync: http request start failed: {e:?}");
            String::from("连不上服务器，请检查地址与 Wi-Fi")
        })?;
    if let Some(body) = &request.body {
        req.write_all(body).map_err(|e| {
            log::warn!("sync: http write failed: {e:?}");
            String::from("发送请求失败")
        })?;
    }
    let mut response = req.submit().map_err(|e| {
        log::warn!("sync: http submit failed: {e:?}");
        String::from("服务器无响应，请稍后再试")
    })?;
    let status = response.status();
    // 按 Content-Length 预留容量（封顶 1 MiB 防畸形头
    // 预占 RAM；无头时 16 KiB 起步）：旧 Vec::new()
    // 几何增长，256 KiB 批量响应要反复 realloc 拷贝
    // 约一倍体量。超限判定与结果不变。
    let reserve = response
        .content_len()
        .map(|len| len.min(1024 * 1024) as usize)
        .unwrap_or(16 * 1024);
    let mut body = Vec::with_capacity(reserve);
    // 堆分配：主任务栈 16KB，勿放 KB 级栈数组（见 import_local_txt 教训）。
    let mut chunk = vec![0u8; 4096];
    loop {
        let read = response.read(&mut chunk).map_err(|e| {
            log::warn!("sync: http read failed: {e:?}");
            String::from("读取服务器响应失败")
        })?;
        if read == 0 {
            break;
        }
        if body.len() + read > MAX_RESPONSE_BYTES {
            log::warn!("sync: response exceeds {MAX_RESPONSE_BYTES} bytes, aborting");
            return Err(String::from("服务器响应太大"));
        }
        body.extend_from_slice(&chunk[..read]);
    }
    Ok((status, body))
}

// ---- 本地书架落盘（TF 卡）----
//
// 路径格式（docs 同步口径）：
//   /sdcard/shelf/index.txt            FQSHELF/1 索引
//   /sdcard/books/<book_id>/<chapter_index>.txt
//                                      章节正文（标题行+段落）
// book_id 是纯数字（sync-client 校验过），chapter_index
// 是目录序号 0 起，与 LocalBook.local_latest_chapter 的
// 连续计数口径一致（local_latest=N 即 0..N 章文件齐全）。

const SHELF_DIR: &str = "/sdcard/shelf";
const SHELF_INDEX_PATH: &str = "/sdcard/shelf/index.txt";
#[cfg(not(feature = "qemu"))]
const BOOKS_DIR: &str = "/sdcard/books";

/// 启动读本地书架：无卡返回空书架+未落盘提示；有卡
/// 读索引（文件不存在=空书架）；索引头损坏时把原文件
/// 改名 index.bad 保留、从空书架开始，绝不盲目覆盖。
/// QEMU 注入 mock 书架演示画面（注明 mock）。
#[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
fn load_shelf(sd_mounted: bool) -> (Shelf, Option<String>) {
    #[cfg(feature = "qemu")]
    {
        let _ = sd_mounted;
        log::warn!("sync: qemu mock shelf injected (no TF/Wi-Fi)");
        return (mock_shelf(), Some(String::from("QEMU mock 数据，未落盘")));
    }
    #[cfg(not(feature = "qemu"))]
    {
        if !sd_mounted {
            return (
                Shelf::new(),
                Some(String::from("无 TF 卡：书架只在内存，未落盘")),
            );
        }
        match std::fs::read_to_string(SHELF_INDEX_PATH) {
            Ok(text) => {
                let parsed = Shelf::parse_index(&text);
                if parsed.header_ok {
                    log::info!(
                        "sync: shelf loaded {} books ({} bad lines skipped)",
                        parsed.shelf.len(),
                        parsed.skipped_lines
                    );
                    (parsed.shelf, None)
                } else {
                    log::warn!("sync: shelf index header invalid, keeping as index.bad");
                    let _ = std::fs::rename(SHELF_INDEX_PATH, "/sdcard/shelf/index.bad");
                    (
                        Shelf::new(),
                        Some(String::from("书架索引损坏，已保留为 index.bad")),
                    )
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Shelf::new(), None),
            Err(e) => {
                log::warn!("sync: read shelf index failed: {e}");
                (Shelf::new(), Some(String::from("书架索引读取失败，未落盘")))
            }
        }
    }
}

/// 遍历扫描目录（根/books/book）的直接子文件，收集
/// `.txt` 候选。目录不存在/读失败跳过不报错（没放书
/// 的目录本来就可能不存在）。
#[cfg(not(feature = "qemu"))]
fn scan_local_txt_candidates() -> Vec<reader_core::local_import::ImportCandidate> {
    let mut candidates = Vec::new();
    for dir in reader_core::local_import::SCAN_DIRS {
        let path = if dir.is_empty() {
            String::from("/sdcard")
        } else {
            format!("/sdcard/{dir}")
        };
        let Ok(entries) = std::fs::read_dir(&path) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }
            let file_name = entry.file_name().to_string_lossy().into_owned();
            if !reader_core::local_import::is_importable_txt_name(&file_name) {
                continue;
            }
            let size_bytes = entry.metadata().map(|m| m.len()).unwrap_or(0);
            candidates.push(reader_core::local_import::ImportCandidate {
                dir: String::from(dir),
                file_name,
                size_bytes,
            });
        }
    }
    candidates
}

/// 流式导入一本本地 TXT：逐块读、解码（UTF-8/GBK
/// 嗅探）、逐行切章落盘 `books/<local-id>/<n>.txt`，
/// 全程有界内存（8KB 读块 + 单行缓冲），大文件不全载
/// RAM。成功返回登记好的 LocalBook；失败返回原因，
/// 已写的半成品章节留在卡上不进书架，重导覆盖。
#[cfg(not(feature = "qemu"))]
fn import_local_txt(
    candidate: &reader_core::local_import::ImportCandidate,
) -> Result<LocalBook, String> {
    use std::io::{Read as _, Write as _};

    let source_path = if candidate.dir.is_empty() {
        format!("/sdcard/{}", candidate.file_name)
    } else {
        format!("/sdcard/{}/{}", candidate.dir, candidate.file_name)
    };
    let mut source =
        std::fs::File::open(&source_path).map_err(|e| format!("打开源文件失败：{e}"))?;
    // 先读一块嗅探编码：UTF-8 BOM/合法 UTF-8 → UTF-8，
    // 否则按 GBK（中文 txt 常见）。UTF-16 直接报不支持，
    // 不导乱码书。
    // 缓冲必须堆分配：主任务栈仅 16KB（sdkconfig
    // ESP_MAIN_TASK_STACK_SIZE），first+chunk 拷贝+解码 out
    // 三个 8KB 栈数组叠加 24KB 必溢出，溢出后不在本函数
    // 崩、而是踩坏栈上返回地址/保存寄存器，表现为随后
    // Display::new 里 LoadProhibited panic 循环
    // （2027-01-01 真机 62ec020，TF 有待导入 txt 时触发）。
    let mut first = vec![0u8; 8192];
    let first_len = source
        .read(&mut first)
        .map_err(|e| format!("读源文件失败：{e}"))?;
    if first[..first_len].starts_with(&[0xFF, 0xFE])
        || first[..first_len].starts_with(&[0xFE, 0xFF])
    {
        return Err(String::from("UTF-16 编码不支持，请转 UTF-8/GBK"));
    }
    let encoding = if looks_like_utf8(&first[..first_len]) {
        encoding_rs::UTF_8
    } else {
        encoding_rs::GBK
    };
    log::info!(
        "sync: import {} encoding={}",
        candidate.file_name,
        encoding.name()
    );
    let mut decoder = encoding.new_decoder();

    let book_id = candidate.book_id();
    let book_dir = format!("{BOOKS_DIR}/{book_id}");
    std::fs::create_dir_all(&book_dir).map_err(|e| format!("建章节目录失败：{e}"))?;

    let mut splitter = reader_core::local_import::ChapterSplitter::new();
    let mut writer: Option<std::io::BufWriter<std::fs::File>> = None;
    let mut first_title = String::new();
    let mut word_count: u64 = 0;

    // 逐行处理闭包借用太多状态，写成内联块宏式流程：
    // feed 一行 → 可能开新章 → 写正文行。
    macro_rules! feed_line {
        ($line:expr) => {{
            let line: &str = $line;
            word_count += line.chars().count() as u64;
            if let Some(title) = splitter.feed_line(line) {
                if let Some(mut prev) = writer.take() {
                    prev.flush().map_err(|e| format!("写章节失败：{e}"))?;
                }
                if splitter.chapters_started() == 1 {
                    first_title = title.clone();
                }
                let index = splitter.chapters_started() - 1;
                let file = std::fs::File::create(format!("{book_dir}/{index}.txt"))
                    .map_err(|e| format!("建章节文件失败：{e}"))?;
                let mut next = std::io::BufWriter::with_capacity(8192, file);
                next.write_all(title.as_bytes())
                    .and_then(|()| next.write_all(b"\n\n"))
                    .map_err(|e| format!("写章节失败：{e}"))?;
                writer = Some(next);
            }
            if !splitter.line_is_title() {
                if let Some(current) = writer.as_mut() {
                    current
                        .write_all(line.as_bytes())
                        .and_then(|()| current.write_all(b"\n"))
                        .map_err(|e| format!("写章节失败：{e}"))?;
                }
            }
        }};
    }

    let mut pending = String::new();
    // first 直接复用为读块，不再拷贝一份（同上栈溢出教训）。
    let mut chunk = first;
    let mut chunk_len = first_len;
    let mut out = vec![0u8; 8192];
    loop {
        let last = chunk_len == 0;
        // 解码一块进 pending，再按行消费完整行。
        let mut decoded = String::new();
        let mut read_pos = 0usize;
        loop {
            // encoding_rs 的 decode_to_string 需要 &mut String
            // 且容量足够；用 decode 到字节缓冲再拼更可控。
            let (result, read, written, _) =
                decoder.decode_to_utf8(&chunk[read_pos..chunk_len], &mut out, last);
            read_pos += read;
            decoded.push_str(&String::from_utf8_lossy(&out[..written]));
            match result {
                encoding_rs::CoderResult::InputEmpty => break,
                encoding_rs::CoderResult::OutputFull => continue,
            }
        }
        pending.push_str(&decoded);
        while let Some(pos) = pending.find('\n') {
            let line: String = pending.drain(..=pos).collect();
            feed_line!(line.trim_end_matches(['\n', '\r']));
        }
        // 无换行的超长行：切段喂入防单行吃光 RAM。
        while pending.len() > 16_384 {
            let mut cut = 16_384;
            while !pending.is_char_boundary(cut) {
                cut -= 1;
            }
            let segment: String = pending.drain(..cut).collect();
            feed_line!(&segment);
        }
        if last {
            break;
        }
        chunk_len = source
            .read(&mut chunk)
            .map_err(|e| format!("读源文件失败：{e}"))?;
    }
    if !pending.trim().is_empty() {
        let line = pending.trim_end_matches(['\n', '\r']).to_string();
        feed_line!(&line);
    }
    if let Some(mut current) = writer.take() {
        current.flush().map_err(|e| format!("写章节失败：{e}"))?;
    }
    let chapters = splitter.chapters_started();
    if chapters == 0 {
        return Err(String::from("文件没有可读正文"));
    }
    // 全文无标题时首章暂名卷首，改回全文（与 parse_book
    // 口径一致）；单章文件有界，整读改首行可接受。
    if chapters == 1 && first_title == "卷首" {
        let path = format!("{book_dir}/0.txt");
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(rest) = text.strip_prefix("卷首\n") {
                let _ = std::fs::write(&path, format!("全文\n{rest}"));
            }
        }
    }
    let mut book = LocalBook::new(book_id, candidate.title());
    book.local_latest_chapter = chapters;
    book.chapter_count = Some(u64::from(chapters));
    book.word_count = Some(word_count);
    Ok(book)
}

/// 首块是否像 UTF-8：合法 UTF-8（允许尾部截断的多字节
/// 序列）→ 是；出现非法序列 → 按 GBK 处理。
#[cfg(not(feature = "qemu"))]
fn looks_like_utf8(bytes: &[u8]) -> bool {
    match core::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(e) => {
            // error_len None = 尾部不完整序列（块边界截断），
            // 前面都合法 → 仍判 UTF-8。
            e.error_len().is_none()
        }
    }
}

/// TF 目录存在性缓存：shelf 目录与当前书目录整轮
/// 各 create_dir_all 一次。旧路径每章落盘做两次
/// create_dir_all（书目录 + shelf 目录），100 章同书
/// 就是 200 次目录遍历（FAT 上每次都要走目录项）。
/// 前提：目录只由本进程在挂载后创建；外部删目录
/// 不在保证内——写失败时调用方 invalidate，下次
/// 重试重新建目录自愈。索引逐章 persist 的耐久性
/// 语义不在本优化范围（批末 persist 待 Maicy 拍板），
/// 这里只省建目录，索引仍逐章写。
#[derive(Default)]
#[cfg_attr(feature = "qemu", allow(dead_code))]
struct DirCache {
    shelf_ensured: bool,
    book_dir: Option<String>,
}

impl DirCache {
    fn ensure_shelf_dir(&mut self) -> std::io::Result<()> {
        if !self.shelf_ensured {
            std::fs::create_dir_all(SHELF_DIR)?;
            self.shelf_ensured = true;
        }
        Ok(())
    }

    #[cfg(not(feature = "qemu"))]
    fn ensure_book_dir(&mut self, book_id: &str) -> std::io::Result<String> {
        let dir = format!("{BOOKS_DIR}/{book_id}");
        if self.book_dir.as_deref() != Some(dir.as_str()) {
            std::fs::create_dir_all(&dir)?;
            self.book_dir = Some(dir.clone());
        }
        Ok(dir)
    }

    fn invalidate(&mut self) {
        self.shelf_ensured = false;
        self.book_dir = None;
    }
}

fn write_shelf_index(shelf: &Shelf, dirs: &mut DirCache) -> std::io::Result<()> {
    dirs.ensure_shelf_dir()?;
    std::fs::write(SHELF_INDEX_PATH, shelf.to_index_string())
}

/// 章节正文落盘：首行标题，空行，段落逐行。
/// BufWriter 逐段写（标题/段落直接进缓冲），不再
/// 整章拼一份 String 再 fs::write（省一次整章分配+
/// 拷贝）；落盘字节与旧路径逐字节一致，flush 错误
/// 同样上报（不靠 Drop 静默吞）。
#[cfg(not(feature = "qemu"))]
fn write_chapter_file(
    book_id: &str,
    chapter_index: u32,
    content: &ChapterContent,
    dirs: &mut DirCache,
) -> std::io::Result<()> {
    use std::io::Write as _;
    let dir = dirs.ensure_book_dir(book_id)?;
    let file = std::fs::File::create(format!("{dir}/{chapter_index}.txt"))?;
    let mut writer = std::io::BufWriter::with_capacity(8192, file);
    writer.write_all(content.title.as_bytes())?;
    writer.write_all(b"\n\n")?;
    for paragraph in &content.paragraphs {
        writer.write_all(paragraph.as_bytes())?;
        writer.write_all(b"\n")?;
    }
    writer.flush()
}

/// UpdateEvent → 进度横幅（标题, 细节）：哪本书、
/// 第几章/共几章一眼可见。
#[cfg(not(feature = "qemu"))]
fn describe_update_event(event: &UpdateEvent) -> (String, String) {
    match event {
        UpdateEvent::Checking {
            title,
            book_pos,
            book_count,
            ..
        } => (
            String::from("更新中…"),
            format!("检测（{}/{}）：《{}》", book_pos + 1, book_count, title),
        ),
        UpdateEvent::TitleEnriched { title, .. } => {
            (String::from("更新中…"), format!("已补齐书名：《{title}》"))
        }
        UpdateEvent::Checked {
            title,
            remote_latest,
            pending,
            ..
        } => (
            String::from("更新中…"),
            format!("《{title}》远端共 {remote_latest} 章，待下载 {pending} 章"),
        ),
        UpdateEvent::ChapterProgress {
            title,
            chapter_index,
            chapter_total,
            pending_pos,
            pending_total,
            ..
        } => (
            String::from("更新中…"),
            format!(
                "《{}》第 {} / {} 章（本次 {}/{}）",
                title,
                chapter_index + 1,
                chapter_total,
                pending_pos,
                pending_total
            ),
        ),
        UpdateEvent::BookDone {
            title, downloaded, ..
        } => (
            String::from("更新中…"),
            format!("《{title}》完成，本次下载 {downloaded} 章"),
        ),
        UpdateEvent::Finished { summary } => (
            String::from("更新完成"),
            format!(
                "检测 {} 本，{} 本有新章节，共下载 {} 章",
                summary.books_checked, summary.books_updated, summary.chapters_downloaded
            ),
        ),
        UpdateEvent::Failed { message, .. } => (String::from("更新失败"), message.clone()),
    }
}

// ---- QEMU mock 数据（无 Wi-Fi/无 TF 演示画面）----

#[cfg(feature = "qemu")]
fn mock_shelf() -> Shelf {
    let mut shelf = Shelf::new();
    let mut local = LocalBook::new(
        reader_core::local_import::local_book_id("", "致各位玩家.txt"),
        String::from("致各位玩家（mock 本地书）"),
    );
    local.local_latest_chapter = 866;
    shelf.add(local);
    let mut a = LocalBook::new(String::from("111"), String::from("山外山（mock）"));
    a.author = Some(String::from("佚名"));
    a.word_count = Some(1_234_567);
    a.chapter_count = Some(12);
    a.local_latest_chapter = 10;
    a.remote_latest_chapter = Some(12);
    shelf.add(a);
    let mut b = LocalBook::new(String::from("222"), String::from("雾桥夜话集（mock）"));
    b.author = Some(String::from("林晚舟"));
    b.local_latest_chapter = 5;
    b.remote_latest_chapter = Some(5);
    shelf.add(b);
    let mut c = LocalBook::new(String::from("333"), String::from("青崖山志（mock）"));
    c.local_latest_chapter = 0;
    c.remote_latest_chapter = Some(3);
    shelf.add(c);
    shelf
}

/// QEMU mock 章节正文：与 mock 书架的本地章数对齐
/// （111 本地 10 章、222 本地 5 章、333 本地 0 章），
/// 存储格式与真机落盘一致（标题行+空行+段落逐行）。
/// 每章约两页（16px 默认版式），够演示翻页与跨章。
/// 正文用常用字写成（GB2312 子集内），避免缺字 □。
#[cfg(feature = "qemu")]
fn mock_chapter_text(book_id: &str, chapter_index: u32) -> Option<String> {
    let (book, local) = match book_id {
        "111" => ("山外山", 10),
        "222" => ("雾桥夜话集", 5),
        // 搜索加入的演示书：mock 备 3 章正文（非真实正文），
        // 让加书架后能直接进阅读页演示翻页。
        "7143038691944959011" => ("十日终焉", 3),
        id if reader_core::local_import::is_local_book_id(id) => ("致各位玩家", 866),
        _ => return None,
    };
    if chapter_index >= local {
        return None;
    }
    let n = chapter_index + 1;
    let paragraphs = [
        format!("第{n}章的故事，从清晨的雾气里开始。山路弯弯，石阶上还带着夜里的潮气，挑担的人走得很慢，担子两头的水桶轻轻晃着，洒出细细的水花。"),
        String::from("镇口的老桥已经站了许多年，桥栏上的石狮子被摸得发亮。卖茶的人支起小摊，壶里的水刚烧开，白汽一团一团地往上冒，混在雾里分不清楚。"),
        String::from("少年背着书箱从桥上走过，心里想着先生昨日说的话：读书不是把字记在纸上，而是把路走进心里。他走一步，默念一句，脚步越来越稳。"),
        String::from("半山腰有一座小亭，亭里坐着看山的人。老人说，山外还有山，河外还有河，人这一辈子，就是从一座山走到另一座山，中间歇脚的地方叫做日子。"),
        String::from("风从松林里穿过来，带着松针和泥土的味道。少年停下来，望着远处层层叠叠的山影，忽然明白，路再长，也是一步一步走出来的，不必着急。"),
        String::from("太阳升起来的时候，雾气慢慢散了。镇子里的炊烟一缕一缕飘向天空，桥下的河水亮得像一条银带。少年加快脚步，向着书院的方向走去。"),
    ];
    let mut text = format!("第{n}章 {book}（mock）\n\n");
    for paragraph in &paragraphs {
        text.push_str(paragraph);
        text.push('\n');
    }
    Some(text)
}

/// 板载直连执行层：direct-client 纯逻辑 + esp-idf-svc
/// 阻塞 HTTP/mbedTLS + esp_random 熵 + SNTP 时钟 +
/// NVS 单设备身份。无同步服务器地址时搜索走这里；
/// 目录/正文直连下载尚未接一键更新（先模拟器跑通，
/// docs/direct-mode.md）。QEMU 无 Wi-Fi 走 mock 传输
/// 跑同一条链并如实标注。
#[cfg_attr(feature = "qemu", allow(dead_code))]
mod direct {
    use super::*;
    use direct_client::{
        register_device, BlockingTransport, DeviceIdentity, DirectClient, DirectError,
        HttpRequest as DirectRequest, HttpResponse as DirectResponse, RegisterEntropy, SignEntropy,
    };

    const KEY_DIRECT_DEVICE: &core::ffi::CStr = c"direct_dev";

    pub struct EspTransport;

    impl BlockingTransport for EspTransport {
        fn execute(&mut self, request: &DirectRequest) -> Result<DirectResponse, DirectError> {
            let connection = EspHttpConnection::new(&Configuration {
                timeout: Some(HTTP_TIMEOUT),
                follow_redirects_policy: FollowRedirectsPolicy::FollowNone,
                buffer_size: Some(4096),
                ..Default::default()
            })
            .map_err(|e| {
                log::warn!("direct: http init failed: {e:?}");
                DirectError::Transport(String::from("网络初始化失败"))
            })?;
            let mut client = Client::wrap(connection);
            let headers: Vec<(&str, &str)> = request
                .headers
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            let method = if request.method == "POST" {
                Method::Post
            } else {
                Method::Get
            };
            let mut req = client
                .request(method, &request.url, &headers)
                .map_err(|e| {
                    log::warn!("direct: http start failed: {e:?}");
                    DirectError::Transport(String::from("连不上番茄服务器，请检查 Wi-Fi"))
                })?;
            if let Some(body) = &request.body {
                req.write_all(body).map_err(|e| {
                    log::warn!("direct: http write failed: {e:?}");
                    DirectError::Transport(String::from("发送请求失败"))
                })?;
            }
            let mut response = req.submit().map_err(|e| {
                log::warn!("direct: http submit failed: {e:?}");
                DirectError::Transport(String::from("番茄服务器无响应，请稍后再试"))
            })?;
            let status = response.status();
            let reserve = response
                .content_len()
                .map(|len| len.min(1024 * 1024) as usize)
                .unwrap_or(16 * 1024);
            let mut body = Vec::with_capacity(reserve);
            let mut chunk = vec![0u8; 4096];
            loop {
                let read = response.read(&mut chunk).map_err(|e| {
                    log::warn!("direct: http read failed: {e:?}");
                    DirectError::Transport(String::from("读取响应失败"))
                })?;
                if read == 0 {
                    break;
                }
                if body.len() + read > MAX_RESPONSE_BYTES {
                    return Err(DirectError::Transport(String::from("响应过大，已中止")));
                }
                body.extend_from_slice(&chunk[..read]);
            }
            Ok(DirectResponse { status, body })
        }
    }

    fn fill_random(buf: &mut [u8]) {
        // SAFETY: esp_fill_random 写满传入缓冲。
        unsafe {
            esp_idf_svc::sys::esp_fill_random(
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len(),
            );
        }
    }

    fn random_array<const N: usize>() -> [u8; N] {
        let mut buf = [0u8; N];
        fill_random(&mut buf);
        buf
    }

    /// 签名要真实墙钟：先 SNTP 对时（最多等约 5 秒），
    /// 对不上就报错不发签名请求（错时间戳必被上游拒，
    /// 还白耗风控额度）。
    fn now_secs_synced() -> Result<i64, String> {
        use std::time::{SystemTime, UNIX_EPOCH};
        let now = || {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0)
        };
        // 2024-01-01 之后视为已对时。
        if now() > 1_704_067_200 {
            return Ok(now());
        }
        let sntp = esp_idf_svc::sntp::EspSntp::new_default()
            .map_err(|e| format!("对时初始化失败：{e:?}"))?;
        for _ in 0..50 {
            if sntp.get_sync_status() == esp_idf_svc::sntp::SyncStatus::Completed
                && now() > 1_704_067_200
            {
                return Ok(now());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err(String::from("网络对时失败，直连签名需要准确时间，请重试"))
    }

    fn sign_entropy() -> Result<SignEntropy, String> {
        Ok(SignEntropy {
            timestamp_secs: now_secs_synced()?,
            ladon_random: random_array(),
            argus_rand: i32::from_le_bytes(random_array()),
            gorgon_random: random_array(),
        })
    }

    fn load_identity() -> Option<DeviceIdentity> {
        match crate::wifi::get_blob(KEY_DIRECT_DEVICE) {
            Ok(Some(bytes)) => core::str::from_utf8(&bytes)
                .ok()
                .and_then(DeviceIdentity::parse),
            _ => None,
        }
    }

    fn save_identity(id: &DeviceIdentity) {
        if let Err(e) = crate::wifi::set_blob(KEY_DIRECT_DEVICE, id.serialize().as_bytes()) {
            log::warn!("direct: save device identity failed: {e:?}");
        }
    }

    /// 拿直连客户端：有持久化身份直接用，没有才注册
    /// 一次并存 NVS（注册失败不重试整链，防风控）。
    fn client() -> Result<DirectClient, String> {
        if let Some(id) = load_identity() {
            log::info!("direct: reuse persisted device identity");
            return DirectClient::new(id).map_err(|e| e.message());
        }
        log::info!("direct: registering single device identity");
        let entropy = RegisterEntropy {
            sign: sign_entropy()?,
            tt_random32: random_array(),
            register_iv: random_array(),
            openudid_bytes: random_array(),
            cdid_bytes: random_array(),
            uuid_bytes: random_array(),
            mac_bytes: random_array(),
            rom_bytes: random_array(),
        };
        let mut transport = EspTransport;
        let id = register_device(&mut transport, &entropy).map_err(|e| e.message())?;
        save_identity(&id);
        DirectClient::new(id).map_err(|e| e.message())
    }

    pub fn search_direct(query: &str) -> Result<Vec<SearchHit>, String> {
        let client = client()?;
        let mut transport = EspTransport;
        client
            .search(&mut transport, query, &sign_entropy()?)
            .map_err(|e| e.message())
    }

    /// QEMU mock 直连全链：固定测试身份 + 录制形状响应，
    /// 真跑签名装配/搜索解析/目录解析/正文 AES 解密，
    /// 日志逐段标注 mock。返回搜索结果进结果屏截图。
    #[cfg(feature = "qemu")]
    pub fn qemu_mock_direct_chain(query: &str) -> Result<Vec<SearchHit>, String> {
        struct MockTransport {
            chapter_b64: String,
        }
        impl BlockingTransport for MockTransport {
            fn execute(&mut self, req: &DirectRequest) -> Result<DirectResponse, DirectError> {
                for name in ["x-argus", "x-ladon", "x-khronos"] {
                    if !req.headers.iter().any(|(k, _)| k == name) {
                        return Err(DirectError::Malformed(format!("mock: missing {name}")));
                    }
                }
                let body = if req.url.contains("/search/tab/") {
                    log::info!("direct: qemu mock search (signed, no network)");
                    "{\"code\":0,\"data\":{\"search_tabs\":[{\"tab_type\":3,\"data\":[{\"book_data\":[{\"book_id\":\"7143038691944959011\",\"book_name\":\"十日终焉\",\"author\":\"杀虫队队员\",\"word_number\":\"3201288\",\"serial_count\":\"1496\"}]}]}]}}"
                        .to_string()
                } else if req.url.contains("/directory/all_items/") {
                    log::info!("direct: qemu mock directory (signed, no network)");
                    "{\"code\":0,\"data\":{\"item_data_list\":[{\"item_id\":\"7000000000000000001\",\"title\":\"第一章\"},{\"item_id\":\"7000000000000000002\",\"title\":\"第二章\"}]}}"
                        .to_string()
                } else if req.url.contains("/batch_full/") {
                    log::info!("direct: qemu mock chapter (signed, no network)");
                    format!(
                        "{{\"code\":0,\"data\":[{{\"item_id\":\"7000000000000000001\",\"title\":\"第一章\",\"content\":\"{}\",\"crypt_status\":1}}]}}",
                        self.chapter_b64
                    )
                } else {
                    return Err(DirectError::Transport(format!(
                        "mock: unexpected {}",
                        req.url
                    )));
                };
                Ok(DirectResponse {
                    status: 200,
                    body: body.into_bytes(),
                })
            }
        }

        // 测试向量身份（非真实设备）：secret 与 mock 正文
        // 加密密钥配对，只在 QEMU mock 链用。
        let identity = DeviceIdentity {
            device_id: String::from("1234567890123456"),
            install_id: String::from("1234567890123457"),
            openudid: String::from("0123456789abcdef"),
            cdid: String::from("12345678-1234-4234-8234-123456789abc"),
            secret_key: String::from("00112233445566778899AABBCCDDEEFF"),
        };
        // mock 正文密文：与 direct-client 单测同向量
        // （iv=07*16，gzip("<p>第一段。</p><p>第二段 &amp; 结尾。</p>")）。
        let chapter_b64 = mock_chapter_b64();
        let client = DirectClient::new(identity).map_err(|e| e.message())?;
        let entropy = SignEntropy {
            timestamp_secs: 1_767_225_600,
            ladon_random: [1, 2, 3, 4],
            argus_rand: 12345,
            gorgon_random: [5, 6],
        };
        let mut mock = MockTransport { chapter_b64 };
        let hits = client
            .search(&mut mock, query, &entropy)
            .map_err(|e| e.message())?;
        let first = hits
            .first()
            .ok_or_else(|| String::from("mock: no hits"))?
            .clone();
        let chapters = client
            .directory(&mut mock, &first.book_id, &entropy)
            .map_err(|e| e.message())?;
        let content = client
            .chapter(&mut mock, &first.book_id, &chapters[0].item_id, &entropy)
            .map_err(|e| e.message())?;
        log::info!(
            "direct: qemu mock chain ok hits={} chapters={} paragraphs={} first={}",
            hits.len(),
            chapters.len(),
            content.paragraphs.len(),
            content
                .paragraphs
                .first()
                .map(String::as_str)
                .unwrap_or("-")
        );
        Ok(hits)
    }

    #[cfg(feature = "qemu")]
    fn mock_chapter_b64() -> String {
        // 由 direct-client 单测同法生成后钉住（见
        // crates/direct-client/src/tests.rs encrypted_chapter）。
        String::from(MOCK_CHAPTER_B64)
    }

    #[cfg(feature = "qemu")]
    const MOCK_CHAPTER_B64: &str = "BwcHBwcHBwcHBwcHBwcHByH2xeJJ9YN68PE6G7CobtymnGxwWqXiWXr7SA6G0BTakos9I9MAag30DxT4BtnIn+yeJDEdU1liOC/5Dt69Jr9fsgcqENYeWVGvUcmroYzS";
}
