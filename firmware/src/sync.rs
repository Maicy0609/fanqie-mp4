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
//! 不自动联网：构造、进同步屏都不发请求；用户点「开始
//! 同步」且 Wi-Fi 已连接才发。Wi-Fi 未连接时只提示先去
//! 连，不自动扫描/连接（射频开关归 wifi 状态机）。同步
//! 结束不断开 Wi-Fi——连接是用户手动建立的，断不断由
//! 用户在 Wi-Fi 屏决定；本层不擅自关射频打断用户意图。
//! TODO(上板验证): 同步后自动断开省电 vs 保持连接的
//! 取舍，等实机电流数据再定。
//!
//! ## 凭据
//!
//! 设备端只存自托管服务的 Bearer token（NVS `reader/
//! sync_tok`，明文，理由同 Wi-Fi 密码：请求时必须拿出
//! 原值做 Authorization 头，hash 没法用），**不存番茄
//! 账号 Cookie**——账号凭证只在服务端。token 绝不进
//! 日志（sync-client 的 Debug 已脱敏，本层也不打 headers）。

use std::time::{Duration, Instant};

use embedded_svc::http::client::Client;
use embedded_svc::http::Method;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection, FollowRedirectsPolicy};
use esp_idf_svc::io::Write as _;
use reader_core::keyboard::{TextInput, TextInputOutcome, TextKey};
use sync_client::{
    parse_chapter, parse_directory, token_keyboard, validate_token, HttpMethod, HttpRequest,
    OfflineCache, SyncAction, SyncConfig, SyncFlow, SyncState, ACCOUNT_PACING_MS,
};

use crate::util::Result;
use crate::wifi::{get_blob, set_blob};

/// 同步 Token 的 NVS key（明文，理由见模块头）。
const KEY_SYNC_TOKEN: &core::ffi::CStr = c"sync_tok";
/// 单请求超时。目录/正文可能慢，15 秒；超时按传输失败
/// 停住等用户重试，不自动重试（省电+防风控）。
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// 响应体上限。目录可达数千章、书架 payload 不小，4 MiB
/// 封顶防畸形响应吃光 RAM；超限按传输失败处理。
const MAX_RESPONSE_BYTES: usize = 4 * 1024 * 1024;

/// 同步服务：状态机 + 离线缓存 + token 键盘。
/// main 持有它；服务器地址真相源在 WifiService（已有
/// NVS `sync_srv`），地址变更后 main 调 `refresh_config`。
pub struct SyncService {
    flow: SyncFlow,
    cache: OfflineCache,
    /// 已保存 token（明文内存副本；不打日志）。
    token: Option<String>,
    token_keyboard: Option<TextInput>,
    token_notice: Option<String>,
    /// 同步屏提示行（未连 Wi-Fi 等本地拦截原因）。
    notice: Option<String>,
    /// 上次 account 请求开始时刻（pacing 1 秒口径）。
    last_account_at: Option<Instant>,
}

impl SyncService {
    /// 构造：读 NVS token、按当前服务器地址建配置。
    /// 不联网、不开射频。
    pub fn new(server_address: Option<&str>) -> Self {
        let token = load_token();
        log::info!(
            "sync: token {} server {} (manual sync only, no auto network)",
            if token.is_some() { "saved" } else { "unset" },
            server_address.unwrap_or("-")
        );
        let config = build_config(server_address, token.as_deref());
        Self {
            flow: SyncFlow::new(config),
            cache: OfflineCache::default(),
            token,
            token_keyboard: None,
            token_notice: None,
            notice: None,
            last_account_at: None,
        }
    }

    pub fn state(&self) -> &SyncState {
        self.flow.state()
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    pub fn token_saved(&self) -> bool {
        self.token.is_some()
    }

    /// 离线缓存只读视图（书架 UI 接入时用）。
    /// TODO: 书架 UI 接入后去掉 allow。
    #[allow(dead_code)]
    pub fn cache(&self) -> &OfflineCache {
        &self.cache
    }

    /// 服务器地址变更后重建配置（地址真相源在 WifiService）。
    pub fn refresh_config(&mut self, server_address: Option<&str>) {
        let config = build_config(server_address, self.token.as_deref());
        if !self.flow.set_config(config) {
            log::warn!("sync: config change ignored while sync running");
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
        self.notice = None;
        let local: Vec<_> = self.cache.progress.values().cloned().collect();
        let mut actions = self.flow.start(local);
        while let Some(action) = actions.pop() {
            let SyncAction::Http(request) = action;
            actions = self.execute(request);
        }
        self.apply_done_summary();
        log::info!("sync: finished state={}", self.flow.state().message());
    }

    /// 执行一个请求并把结果喂回状态机，返回下一步动作。
    fn execute(&mut self, request: HttpRequest) -> Vec<SyncAction> {
        if request.account {
            self.wait_pacing();
            self.last_account_at = Some(Instant::now());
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

    /// account 请求 pacing：距上次开始至少 1 秒（服务端
    /// 口径，超限 429）。阻塞等待——同步本就是阻塞任务。
    fn wait_pacing(&self) {
        if let Some(last) = self.last_account_at {
            let elapsed = last.elapsed();
            let pacing = Duration::from_millis(u64::from(ACCOUNT_PACING_MS));
            if elapsed < pacing {
                std::thread::sleep(pacing - elapsed);
            }
        }
    }

    /// Done 时把汇总落进离线缓存：书架整体替换、采用
    /// 服务端进度、回传成功的清 dirty。失败不改缓存
    /// （状态机保证失败时不交付汇总）。
    fn apply_done_summary(&mut self) {
        let SyncState::Done(summary) = self.flow.state().clone() else {
            return;
        };
        self.cache.shelf = summary.shelf;
        for adopted in summary.adopted {
            self.cache.progress.insert(adopted.book_id.clone(), adopted);
        }
        for book_id in &summary.pushed_book_ids {
            if let Some(progress) = self.cache.progress.get_mut(book_id) {
                progress.dirty = false;
            }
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
        let (status, body) = execute_http(&request)?;
        let chapters = parse_directory(status, &body).map_err(|e| e.message())?;
        let count = chapters.len();
        self.cache
            .directories
            .insert(String::from(book_id), chapters);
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

    fn config_or_err(&self) -> std::result::Result<SyncConfig, String> {
        self.flow
            .config()
            .cloned()
            .ok_or_else(|| String::from("请先设置服务器地址与同步 Token"))
    }

    // ---- Token 键盘（复用英文键盘，掩码）----

    pub fn token_keyboard(&self) -> Option<&TextInput> {
        self.token_keyboard.as_ref()
    }

    pub fn token_notice(&self) -> Option<&str> {
        self.token_notice.as_deref()
    }

    pub fn open_token_keyboard(&mut self) {
        self.token_keyboard = Some(token_keyboard(self.token.as_deref()));
        self.token_notice = None;
    }

    /// Token 键盘按键。返回 true 表示键盘已关闭（确认
    /// 落盘或取消）；确认成功后 main 需调 refresh_config
    /// 让新 token 生效（地址在 WifiService 手里）。
    pub fn press_token_key(&mut self, key: TextKey) -> bool {
        let Some(keyboard) = self.token_keyboard.as_mut() else {
            return true;
        };
        match keyboard.press(key) {
            TextInputOutcome::Confirmed(text) => match validate_token(&text) {
                Ok(token) => {
                    if let Err(e) = save_token(&token) {
                        log::error!("sync: save token failed: {e:?}");
                        self.token_notice = Some(String::from("保存失败，请重试"));
                        self.token_keyboard = Some(token_keyboard(Some(&token)));
                        return false;
                    }
                    log::info!("sync: token saved (value not logged)");
                    self.token = Some(token);
                    self.token_keyboard = None;
                    self.token_notice = None;
                    true
                }
                Err(error) => {
                    self.token_notice = Some(String::from(error.message()));
                    self.token_keyboard = Some(token_keyboard(Some(&text)));
                    false
                }
            },
            TextInputOutcome::Cancelled => {
                self.token_keyboard = None;
                self.token_notice = None;
                true
            }
            TextInputOutcome::Editing => {
                self.token_notice = None;
                false
            }
            TextInputOutcome::Ignored | TextInputOutcome::Invalid(_) => false,
        }
    }
}

fn build_config(server_address: Option<&str>, token: Option<&str>) -> Option<SyncConfig> {
    match (server_address, token) {
        (Some(address), Some(token)) => match SyncConfig::new(address, token) {
            Ok(config) => Some(config),
            Err(e) => {
                log::warn!("sync: stored config invalid: {}", e.message());
                None
            }
        },
        _ => None,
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
    let mut body = Vec::new();
    let mut chunk = [0u8; 4096];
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

// ---- NVS token（明文，理由见模块头；blob 读写复用 wifi）----

fn load_token() -> Option<String> {
    match get_blob(KEY_SYNC_TOKEN) {
        Ok(Some(bytes)) => match core::str::from_utf8(&bytes) {
            Ok(text) => match validate_token(text) {
                Ok(token) => Some(token),
                Err(_) => {
                    log::warn!("sync: stored token invalid, ignoring");
                    None
                }
            },
            Err(_) => {
                log::warn!("sync: stored token not UTF-8, ignoring");
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            log::warn!("sync: load token failed: {e:?}");
            None
        }
    }
}

fn save_token(token: &str) -> Result<()> {
    set_blob(KEY_SYNC_TOKEN, token.as_bytes())
}
