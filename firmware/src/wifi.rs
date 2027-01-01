//! Wi-Fi 执行层：把 reader-core 的 [`WifiFlow`] 状态机接到
//! esp-idf-svc 0.54.2 的 `EspWifi` 上（扫描/连接/NVS 凭据）。
//!
//! **真机状态**：2027-01-01 Maicy 实测扫不到网络；等
//! StaStarted+国家码 CN+关省电+显式扫描参数修复后，
//! 真机报「错误-1」（ESP_FAIL 通用码，启动链任一步都
//! 可能回它）。本轮：每步带步骤名进日志与屏上提示
//! （subscribe/init/get_config/set_config/start/wait_sta/
//! set_country/set_ps/start_scan/get_result）；
//! get_configuration 失败不再静默吞（mode 停 NULL 会让
//! start/scan 回 ESP_FAIL），非 Client 强制 set STA；
//! set_country/set_ps 移到 STA 启动之后（旧顺序在
//! esp_wifi_start 前调 set_ps 语义未定）；scan_start 回
//! ESP_FAIL（IDF 文档即 station 未启动）隔 200ms 重试
//! 一次；日志带内部 SRAM 空闲量排除堆不够。真机是否
//! 扫到待复测，不要把「编译通过」当成「Wi-Fi 能用」。
//!
//! ## 分工
//!
//! - 状态机（何时扫、何时关射频、密码校验、失败重试语义）全在
//!   reader-core `wifi.rs`，本模块只执行它产出的 [`WifiAction`]
//!   并把硬件事件（扫描结果/连接成败）喂回去，不自创状态转移。
//! - 扫描策略沿用状态机的省电口径：**不自动扫描**，只有用户在
//!   Wi-Fi 屏手动点「扫描」才开射频扫一次；单次上限读 settings
//!   的 `wifi_scan_timeout_secs`（默认 30 秒，设置页档位可调）；
//!   扫完/取消/超时/连接失败/断开都 `esp_wifi_stop` 关射频。
//!   输密码期间射频也是关的（状态机保证，本层不提前开）。
//!
//! ## 为什么不用 BlockingWifi / AsyncWifi
//!
//! - `BlockingWifi::scan()` 是阻塞调用：扫满上限（默认 30 秒）
//!   期间主循环冻住，触摸取消、扫描已用秒数刷新、状态机 tick
//!   超时判定全做不了，与「扫描中可取消」的 UI 口径冲突。
//! - AsyncWifi 需要 embassy executor，本固件主循环是同步轮询
//!   （触摸/BOOT/空闲状态机），为 Wi-Fi 引入整套 async 运行时
//!   不划算。
//! - 因此用非阻塞 `EspWifi`：`start_scan(cfg, false)` 后在主
//!   循环 tick 里轮询 `is_scan_done()`；连接同理轮询 `is_up()`
//!   （STA 连上且 netif 拿到 IP 才算成功，同步要用 IP）并监听
//!   `WifiEvent::StaDisconnected` 的 reason 码归类失败原因。
//!   轮询周期就是主循环的 ~20ms，射频事件延迟可忽略。
//!
//! ## 懒初始化与关射频
//!
//! `EspWifi::new` 会 `esp_wifi_init` + 建 netif（lwIP），占
//! RAM 且拉起 Wi-Fi 任务。阅读器大部分时间离线，所以本层
//! 构造时只保存 modem/sysloop 所有权，第一次真正扫描/连接时
//! 才建 `EspWifi`；之后关射频只 `stop()` 不 deinit（deinit/
//! reinit 循环在 IDF 里坑多，stop 已能关射频省电，任务与
//! 缓冲的常驻开销上板实测后再评估要不要 deinit）。
//!
//! `EspWifi::new` 传 `nvs: None`：这样 IDF 的 `nvs_enable=0`，
//! 驱动不会把 SSID/密码另存一份到它自己的 NVS key 里。凭据
//! 的唯一真相源是下面我们自己的 `wifi_cred` key，避免两份
//! 明文、改密码时一份新一份旧。
//!
//! ## 凭据存储（明文，刻意为之）
//!
//! SSID + 密码以 reader-core `WifiCredentials::encode()` 的
//! 字节格式**明文**存 NVS `reader/wifi_cred`，同步服务器地址
//! 明文存 `reader/sync_srv`。理由：连接时必须拿出原始口令做
//! WPA 握手，hash 存了没法用（与 PIN 只存 hash 的道理相反）。
//! 风险：能读出 Flash 的人能看到 Wi-Fi 密码；ESP32-S3 的
//! NVS 加密/Flash 加密留待上板后评估（docs/ui.md 同口径）。
//! 只在连接成功后才存（状态机 SaveCredentials 保证），错密码
//! 不落盘。含密码的动作与凭据**绝不打日志**，日志只出现 SSID。

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use esp_idf_svc::eventloop::{EspSubscription, EspSystemEventLoop, System};
use esp_idf_svc::hal::modem::Modem;
use esp_idf_svc::sys;
use esp_idf_svc::wifi::config::{ScanConfig, ScanType};
use esp_idf_svc::wifi::{
    AccessPointInfo, AuthMethod, ClientConfiguration, Configuration, EspWifi, PmfConfiguration,
    WifiEvent,
};
use reader_core::keyboard::{TextInput, TextInputOutcome, TextKey};
use reader_core::wifi::{
    server_address_keyboard, validate_server_address, WifiAction, WifiCredentials, WifiFailReason,
    WifiFlow, WifiNetwork, WifiSecurity, WifiState,
};

use crate::util::{check, Result};

/// NVS 命名空间，与 bookmark/settings 共用，key 不冲突。
const NAMESPACE: &core::ffi::CStr = c"reader";
/// Wi-Fi 凭据（明文，理由见模块头）。
const KEY_WIFI_CREDENTIALS: &core::ffi::CStr = c"wifi_cred";
/// 同步服务器地址（非秘密，明文无妨）。
const KEY_SYNC_SERVER: &core::ffi::CStr = c"sync_srv";
/// 连接总超时（关联 + DHCP 拿 IP）。BlockingWifi 内部是 15 秒，
/// 这里给 30 秒：弱信号下 DHCP 慢，超时误判会让用户白输密码。
/// TODO(上板验证): 实测弱信号连接耗时后收紧，太长用户干等。
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
/// 单轮动作执行上限：动作→事件→动作的链条正常最多 2~3 步
/// （如扫描结果→RadioOff），超限说明状态机与硬件事件打架，
/// 截断并打 error，不要在主循环里无限转。
const MAX_ACTION_ROUNDS: usize = 8;

/// 带步骤名的射频错误。2027-01-01 真机扫描报「错误-1」
/// （ESP_FAIL 通用码）：启动链上 subscribe/init/get_config/
/// set_config/start/wait_sta/start_scan 任一步都可能回 -1，
/// 只报码分不清哪步。步骤名同时进日志与屏上提示，
/// 下次真机失败一眼定位，不用再猜。
struct StepError {
    step: &'static str,
    code: i32,
}

impl StepError {
    fn new(step: &'static str, e: sys::EspError) -> Self {
        Self {
            step,
            code: e.code(),
        }
    }

    fn code(step: &'static str, code: i32) -> Self {
        Self { step, code }
    }
}

type StepResult<T> = core::result::Result<T, StepError>;

/// 内部 SRAM 空闲字节（诊断日志用）：Wi-Fi 驱动的缓冲
/// 必须在内部 RAM，ESP_FAIL 也可能是内部堆不够的
/// 伪装，日志带上它才能排除。
fn free_internal_heap() -> usize {
    // SAFETY: heap_caps_get_free_size 只读查询，无副作用。
    unsafe { sys::heap_caps_get_free_size(sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_8BIT) }
}

/// Wi-Fi 服务：状态机 + 射频执行 + 凭据/服务器地址 NVS。
/// main 持有它，每轮主循环喂 `tick(delta_ms)`，触摸事件经
/// 下面几个方法进状态机；所有动作执行都收敛在 `execute`。
pub struct WifiService {
    flow: WifiFlow,
    /// 懒初始化的射频：第一次扫描/连接前为 None（见模块头）。
    radio: Option<Radio>,
    /// 建 Radio 需要的所有权，建完后为 None。EspWifi::new
    /// 失败时 modem 已被消费无法重试，靠 radio_init_failed
    /// 记住并直接报错，不要 panic。
    modem: Option<Modem<'static>>,
    radio_init_failed: bool,
    sysloop: EspSystemEventLoop,
    /// 同步服务器地址（NVS 读出，已校验；None = 未设置）。
    server_address: Option<String>,
    /// 服务器地址键盘（打开时 Some），与 Wi-Fi 密码键盘共用
    /// reader-core 英文键盘，只是明文显示。
    server_keyboard: Option<TextInput>,
    /// 服务器地址校验错误行（键盘屏显示），无错误为 None。
    server_notice: Option<String>,
}

/// 已初始化的射频及其进行中操作。`started` 是我们对
/// esp_wifi_start/stop 的镜像：stop 未启动的驱动会报错，
/// 靠它做幂等，不靠猜错误码。
struct Radio {
    wifi: EspWifi<'static>,
    started: bool,
    scanning: bool,
    connecting: bool,
    connect_deadline: Option<Instant>,
    /// StaDisconnected 的 reason 码（事件回调写、tick 读）。
    /// 只在 connecting 期间消费；自己主动断开/关射频触发的
    /// 事件会被清掉，不误报成连接失败。
    disconnect_reason: Arc<Mutex<Option<u16>>>,
    /// ScanDone 事件的 (成功?, 结果数)：诊断用，与
    /// is_scan_done 轮询互相印证（事件没来/来了但 0 条/
    /// status 失败是三种不同病因）。
    scan_done_info: Arc<Mutex<Option<(bool, usize)>>>,
    /// 订阅句柄必须活着，drop 即退订。
    _subscription: EspSubscription<'static, System>,
}

impl WifiService {
    /// 构造服务：读 NVS 凭据与服务器地址、按 settings 的扫描
    /// 上限建状态机。**不开射频、不自动扫描**（省电口径）。
    /// `scan_timeout_secs` 来自 settings 打包（默认 30）。
    pub fn new(modem: Modem<'static>, sysloop: EspSystemEventLoop, scan_timeout_secs: u16) -> Self {
        let saved = load_credentials();
        let server_address = load_server_address();
        log::info!(
            "wifi: scan_timeout={}s saved_ssid={} server={} (radio off, no auto scan)",
            scan_timeout_secs,
            saved.as_ref().map(|c| c.ssid.as_str()).unwrap_or("-"),
            server_address.as_deref().unwrap_or("-"),
        );
        Self {
            flow: WifiFlow::new(scan_timeout_secs, saved),
            radio: None,
            modem: Some(modem),
            radio_init_failed: false,
            sysloop,
            server_address,
            server_keyboard: None,
            server_notice: None,
        }
    }

    pub fn flow(&self) -> &WifiFlow {
        &self.flow
    }

    pub fn server_address(&self) -> Option<&str> {
        self.server_address.as_deref()
    }

    pub fn server_keyboard(&self) -> Option<&TextInput> {
        self.server_keyboard.as_ref()
    }

    pub fn server_notice(&self) -> Option<&str> {
        self.server_notice.as_deref()
    }

    /// 设置页改了扫描时长档位后同步进状态机（持久化归 settings）。
    pub fn set_scan_timeout_secs(&mut self, secs: u16) {
        self.flow.set_scan_timeout_secs(secs);
    }

    // ---- UI 事件入口：进状态机 → 执行产出的动作 ----

    /// 手动点「扫描」。
    pub fn start_scan(&mut self) {
        let actions = self.flow.start_scan();
        self.execute(actions);
    }

    /// 扫描中点「取消扫描」。
    pub fn cancel_scan(&mut self) {
        let actions = self.flow.cancel_scan();
        self.execute(actions);
    }

    /// 列表点选第 `index` 条网络。
    pub fn select_network(&mut self, index: usize) {
        let actions = self.flow.select_network(index);
        self.execute(actions);
    }

    /// 输密码键盘按键。
    pub fn press_password_key(&mut self, key: TextKey) {
        let actions = self.flow.press_key(key);
        self.execute(actions);
    }

    /// 连接失败后原样重试。
    pub fn retry_connect(&mut self) {
        let actions = self.flow.retry_connect();
        self.execute(actions);
    }

    /// 连接失败后改密码（回键盘屏预填）。
    pub fn edit_password(&mut self) {
        let actions = self.flow.edit_password();
        self.execute(actions);
    }

    /// 连接中取消。
    pub fn cancel_connect(&mut self) {
        let actions = self.flow.cancel_connect();
        self.execute(actions);
    }

    /// 回列表（已连接时不断开）。
    pub fn back_to_list(&mut self) {
        let actions = self.flow.back_to_list();
        self.execute(actions);
    }

    /// 主动断开并关射频。
    pub fn disconnect(&mut self) {
        let actions = self.flow.disconnect();
        self.execute(actions);
    }

    /// 打开服务器地址键盘（预填当前地址）。
    pub fn open_server_keyboard(&mut self) {
        self.server_keyboard = Some(server_address_keyboard(self.server_address.as_deref()));
        self.server_notice = None;
    }

    /// 服务器地址键盘按键。返回 true 表示键盘已关闭
    /// （确认成功落盘或取消），调用方据此回上一屏。
    pub fn press_server_key(&mut self, key: TextKey) -> bool {
        let Some(keyboard) = self.server_keyboard.as_mut() else {
            return true;
        };
        match keyboard.press(key) {
            TextInputOutcome::Confirmed(text) => match validate_server_address(&text) {
                Ok(address) => {
                    if let Err(e) = save_server_address(&address) {
                        log::error!("wifi: save server address failed: {e:?}");
                        self.server_notice = Some(String::from("保存失败，请重试"));
                        // 落盘失败不关键盘，输入还在缓冲外——
                        // Confirmed 已带走文本，重新预填回去。
                        self.server_keyboard = Some(server_address_keyboard(Some(&address)));
                        return false;
                    }
                    log::info!("wifi: sync server set to {address}");
                    self.server_address = Some(address);
                    self.server_keyboard = None;
                    self.server_notice = None;
                    true
                }
                Err(error) => {
                    self.server_notice = Some(error.message());
                    // 校验失败保留输入让用户改（Confirmed 已清空
                    // 缓冲，按原文重新预填）。
                    self.server_keyboard = Some(server_address_keyboard(Some(&text)));
                    false
                }
            },
            TextInputOutcome::Cancelled => {
                self.server_keyboard = None;
                self.server_notice = None;
                true
            }
            TextInputOutcome::Editing => {
                self.server_notice = None;
                false
            }
            TextInputOutcome::Ignored | TextInputOutcome::Invalid(_) => false,
        }
    }

    /// 是否已连接（同步/搜索前置判断）。
    pub fn is_connected(&self) -> bool {
        self.flow.connected_ssid().is_some()
    }

    /// 用已保存凭据自动连接（搜索/一键更新入口用）：
    /// 已连接直接返回 SSID；无已保存凭据返回错误文案，
    /// 不扫描、不猜。阻塞轮询到连接成功/失败/超时，
    /// `progress` 每约 500ms 回调一次供调用方刷屏
    /// （阻塞期间主循环停住，进度只能靠回调画）。
    ///
    /// 实现说明：reader-core WifiFlow 没有「连已保存网络」
    /// 入口（本轮不改 crates），这里用其公开 API 组合：
    /// 合成一条已保存 SSID 的扫描结果喂状态机（不执行
    /// StartScan 动作、不真扫描），点选它进密码键盘
    /// （已保存密码自动预填），再喂 Confirm 进连接中。
    /// 状态机全程是真状态，连接成功/失败、凭据保存、
    /// 射频开关都走原路径。TODO(reader-core): 给
    /// WifiFlow 加 connect_saved() 后删掉这段组合。
    pub fn connect_saved_blocking(
        &mut self,
        progress: &mut dyn FnMut(&str),
    ) -> core::result::Result<String, String> {
        if let Some(ssid) = self.flow.connected_ssid() {
            return Ok(String::from(ssid));
        }
        let Some(saved) = load_credentials() else {
            return Err(String::from("未保存 Wi-Fi，请先在设置里连接一次"));
        };
        // 非列表状态先收敛回列表（失败态/已连接态/输密码中）。
        match self.flow.state() {
            WifiState::Idle => {}
            WifiState::Scanning => self.cancel_scan(),
            WifiState::EnteringPassword | WifiState::Failed | WifiState::Connected => {
                self.back_to_list();
            }
            WifiState::Connecting => {}
        }
        if self.flow.state() != WifiState::Connecting {
            // 合成扫描结果：只喂状态机，不执行 StartScan
            // 动作（射频此时不开）；on_scan_results 产出的
            // RadioOff 也不执行（射频本就没开）。
            let _ = self.flow.start_scan();
            let _ = self.flow.on_scan_results(vec![WifiNetwork {
                ssid: saved.ssid.clone(),
                rssi_dbm: -50,
                security: saved.security,
                channel: 0,
            }]);
            self.select_network(0);
            if self.flow.state() == WifiState::EnteringPassword {
                // 预填的是已保存密码，确认即连接。
                self.press_password_key(TextKey::Confirm);
            }
        }
        if self.flow.state() != WifiState::Connecting {
            return Err(String::from(
                "已保存 Wi-Fi 无法发起连接，请到设置里手动连接",
            ));
        }
        log::info!("wifi: auto-connect saved ssid={}", saved.ssid);
        let started = Instant::now();
        let mut last_progress = Instant::now() - Duration::from_millis(500);
        loop {
            self.tick(50);
            match self.flow.state() {
                WifiState::Connected => {
                    return Ok(String::from(
                        self.flow.connected_ssid().unwrap_or(&saved.ssid),
                    ));
                }
                WifiState::Failed => {
                    let reason = self
                        .flow
                        .fail_reason()
                        .map(|r| r.message())
                        .unwrap_or("连接失败");
                    return Err(format!("Wi-Fi 连接失败：{reason}"));
                }
                _ => {}
            }
            if started.elapsed() > CONNECT_TIMEOUT + Duration::from_secs(5) {
                self.cancel_connect();
                return Err(String::from("Wi-Fi 连接超时，请靠近路由器重试"));
            }
            if last_progress.elapsed() >= Duration::from_millis(500) {
                last_progress = Instant::now();
                progress(&format!(
                    "正在连接 Wi-Fi {}（{} 秒）…",
                    saved.ssid,
                    started.elapsed().as_secs()
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// 断开并关射频省电（搜索/更新结束、且连接是本次
    /// 自动建立时由调用方决定调用；用户手动连的不动）。
    pub fn disconnect_and_radio_off(&mut self) {
        if self.is_connected() {
            self.disconnect();
        }
    }

    /// 主循环周期 tick：状态机超时判定 + 轮询射频事件。
    /// `delta_ms` 是距上次 tick 的真实毫秒（扫描上限靠它算）。
    pub fn tick(&mut self, delta_ms: u32) {
        let actions = self.flow.tick(delta_ms);
        self.execute(actions);
        self.poll_radio();
    }

    // ---- 动作执行 ----

    /// 执行一串状态机动作；执行中产生的硬件事件（扫描启动
    /// 失败、连接立即失败等）回喂状态机后可能再产出动作，
    /// 循环到没有新动作为止（有上限，见 MAX_ACTION_ROUNDS）。
    fn execute(&mut self, mut actions: Vec<WifiAction>) {
        for _ in 0..MAX_ACTION_ROUNDS {
            if actions.is_empty() {
                return;
            }
            let mut follow_up = Vec::new();
            for action in actions {
                follow_up.extend(self.execute_one(action));
            }
            actions = follow_up;
        }
        log::error!("wifi: action chain exceeded {MAX_ACTION_ROUNDS} rounds, dropping rest");
    }

    fn execute_one(&mut self, action: WifiAction) -> Vec<WifiAction> {
        match action {
            WifiAction::StartScan { timeout_ms } => self.action_start_scan(timeout_ms),
            WifiAction::StopScan => {
                self.action_stop_scan();
                Vec::new()
            }
            WifiAction::RadioOff => {
                self.action_radio_off();
                Vec::new()
            }
            WifiAction::Connect(credentials) => self.action_connect(&credentials),
            WifiAction::SaveCredentials(credentials) => {
                // 明文落盘，理由见模块头。日志只打 SSID。
                match save_credentials(&credentials) {
                    Ok(()) => log::info!("wifi: credentials saved for {}", credentials.ssid),
                    Err(e) => log::error!(
                        "wifi: save credentials for {} failed: {e:?}",
                        credentials.ssid
                    ),
                }
                Vec::new()
            }
            WifiAction::Disconnect => {
                self.action_disconnect();
                Vec::new()
            }
        }
    }

    fn action_start_scan(&mut self, timeout_ms: u32) -> Vec<WifiAction> {
        log::info!(
            "wifi: manual scan start (cap {timeout_ms}ms) free_internal={}",
            free_internal_heap()
        );
        let result = self.ensure_radio_started().and_then(|radio| {
            *radio.scan_done_info.lock().unwrap() = None;
            // 显式主动扫描参数，不吃 ScanConfig::default 的
            // min/max=0（IDF 默认驻留）：每信道 100~300ms、
            // 全信道（channel None）、show_hidden 让隐藏
            // SSID 的 AP 也进结果（空 SSID 随后被状态机过滤，
            // 但同名隐藏网络能被看见）。ESP32-S3 只有
            // 2.4GHz，5GHz 网络本来就扫不到，空结果提示
            // 已在状态机明说。
            let config = ScanConfig {
                scan_type: ScanType::Active {
                    min: Duration::from_millis(100),
                    max: Duration::from_millis(300),
                },
                show_hidden: true,
                ..ScanConfig::default()
            };
            log::info!(
                "wifi: step=start_scan active 100-300ms/ch all-channels show_hidden \
                 sta_enabled={:?} sta_started={:?} free_internal={}",
                radio.wifi.driver().is_sta_enabled(),
                radio.wifi.driver().is_sta_started(),
                free_internal_heap()
            );
            match radio.wifi.start_scan(&config, false) {
                Ok(()) => {
                    radio.scanning = true;
                    Ok(())
                }
                Err(e) if e.code() == sys::ESP_FAIL => {
                    // IDF 文档：esp_wifi_scan_start 回 ESP_FAIL
                    // 即「station mode has not been started yet」。
                    // StaStarted 事件已到但驱动内部 STA 状态
                    // 可能还没落稳，隔 200ms 重试一次；
                    // 还失败就带步骤名上屏，不再无名 -1。
                    log::warn!(
                        "wifi: step=start_scan ESP_FAIL (sta not started?), \
                         retry in 200ms sta_started={:?}",
                        radio.wifi.driver().is_sta_started()
                    );
                    crate::util::freertos_delay_ms(200);
                    radio
                        .wifi
                        .start_scan(&config, false)
                        .map(|()| {
                            radio.scanning = true;
                        })
                        .map_err(|e| StepError::new("start_scan", e))
                }
                Err(e) => Err(StepError::new("start_scan", e)),
            }
        });
        if let Err(e) = result {
            // 步骤名 + 错误码上屏 + 日志，不再冒充扫描超时，
            // 也不再是无名「错误-1」。
            log::error!(
                "wifi: scan failed step={} code={} free_internal={}",
                e.step,
                e.code,
                free_internal_heap()
            );
            return self
                .flow
                .on_scan_error(format!("扫描失败：{} 错误{}，请重试", e.step, e.code));
        }
        Vec::new()
    }

    fn action_stop_scan(&mut self) {
        if let Some(radio) = self.radio.as_mut() {
            if radio.scanning {
                if let Err(e) = radio.wifi.stop_scan() {
                    // 扫描刚好自己结束时 stop_scan 可能报错，
                    // 结果随后会被迟到忽略逻辑丢弃，不算故障。
                    log::debug!("wifi: stop_scan: {e:?} (scan may have just finished)");
                }
                radio.scanning = false;
            }
        }
    }

    fn action_radio_off(&mut self) {
        if let Some(radio) = self.radio.as_mut() {
            radio.scanning = false;
            radio.connecting = false;
            radio.connect_deadline = None;
            if radio.started {
                match radio.wifi.stop() {
                    Ok(()) => log::info!("wifi: radio off (esp_wifi_stop)"),
                    Err(e) => log::warn!("wifi: esp_wifi_stop failed: {e:?}"),
                }
                radio.started = false;
            }
            // 关射频触发的 StaDisconnected 不是连接失败，清掉。
            *radio.disconnect_reason.lock().unwrap() = None;
        }
    }

    fn action_connect(&mut self, credentials: &WifiCredentials) -> Vec<WifiAction> {
        // 日志只打 SSID，密码绝不进日志。
        log::info!("wifi: connecting to {}", credentials.ssid);
        let config = match client_configuration(credentials) {
            Ok(config) => config,
            Err(e) => {
                log::error!(
                    "wifi: build client config for {} failed: {e:?}",
                    credentials.ssid
                );
                return self.flow.on_connect_result(Err(WifiFailReason::Other));
            }
        };
        let result = self.ensure_radio_started().and_then(|radio| {
            *radio.disconnect_reason.lock().unwrap() = None;
            radio
                .wifi
                .set_configuration(&Configuration::Client(config))
                .map_err(|e| StepError::new("set_config", e))?;
            radio
                .wifi
                .connect()
                .map_err(|e| StepError::new("connect", e))?;
            radio.connecting = true;
            radio.connect_deadline = Some(Instant::now() + CONNECT_TIMEOUT);
            Ok(())
        });
        if let Err(e) = result {
            log::error!(
                "wifi: connect to {} failed step={} code={}",
                credentials.ssid,
                e.step,
                e.code
            );
            return self.flow.on_connect_result(Err(WifiFailReason::Other));
        }
        Vec::new()
    }

    fn action_disconnect(&mut self) {
        if let Some(radio) = self.radio.as_mut() {
            radio.connecting = false;
            radio.connect_deadline = None;
            if radio.started {
                if let Err(e) = radio.wifi.disconnect() {
                    log::debug!("wifi: disconnect: {e:?} (may not be connected)");
                }
            }
            *radio.disconnect_reason.lock().unwrap() = None;
        }
    }

    /// 确保射频已初始化并 start。首次调用建 EspWifi（懒初始化，
    /// 见模块头）；之后 stop 过的重新 start。每步失败带步骤名
    /// 返回（见 StepError），成功也逐行打 step 日志，
    /// 真机串口日志能逐段对表。
    fn ensure_radio_started(&mut self) -> StepResult<&mut Radio> {
        if self.radio.is_none() {
            if self.radio_init_failed {
                return Err(StepError::code("init", sys::ESP_ERR_INVALID_STATE));
            }
            let modem = self
                .modem
                .take()
                .ok_or_else(|| StepError::code("init", sys::ESP_ERR_INVALID_STATE))?;
            let disconnect_reason = Arc::new(Mutex::new(None));
            let reason_sink = disconnect_reason.clone();
            let scan_done_info = Arc::new(Mutex::new(None));
            let scan_sink = scan_done_info.clone();
            // 先订阅再建 EspWifi：驱动自己的状态订阅与我们的
            // reason 订阅互不影响，顺序不敏感，但先订阅不会漏
            // 掉 init 期间的事件。
            let subscription = self
                .sysloop
                .subscribe::<WifiEvent, _>(move |event| match event {
                    WifiEvent::StaDisconnected(disconnected) => {
                        *reason_sink.lock().unwrap() = Some(disconnected.reason());
                    }
                    WifiEvent::ScanDone(done) => {
                        log::info!(
                            "wifi: ScanDone event success={} number={} id={}",
                            done.is_successful(),
                            done.len(),
                            done.id()
                        );
                        *scan_sink.lock().unwrap() = Some((done.is_successful(), done.len()));
                    }
                    WifiEvent::StaStarted => log::info!("wifi: StaStarted event"),
                    WifiEvent::StaStopped => log::info!("wifi: StaStopped event"),
                    _ => {}
                })
                .map_err(|e| StepError::new("subscribe", e))?;
            log::info!(
                "wifi: step=subscribe ok free_internal={}",
                free_internal_heap()
            );
            // nvs: None → IDF nvs_enable=0，驱动不另存凭据（模块头）。
            let wifi = match EspWifi::new(modem, self.sysloop.clone(), None) {
                Ok(wifi) => wifi,
                Err(e) => {
                    // modem 已被消费，无法重试；记住失败，
                    // 后续扫描/连接直接报错走状态机失败路径。
                    self.radio_init_failed = true;
                    return Err(StepError::new("init", e));
                }
            };
            log::info!(
                "wifi: step=init ok (EspWifi lazy, first use) free_internal={}",
                free_internal_heap()
            );
            self.radio = Some(Radio {
                wifi,
                started: false,
                scanning: false,
                connecting: false,
                connect_deadline: None,
                disconnect_reason,
                scan_done_info,
                _subscription: subscription,
            });
        }
        let radio = self.radio.as_mut().unwrap();
        if !radio.started {
            // 扫描/连接前必须先有 STA 配置，esp_wifi_start 才能
            // 起 STA 接口；空配置（SSID 空）只起接口不连任何
            // 网络，扫描照常。连接路径随后会 set 真配置。
            // 旧代码只在 Configuration::None 时 set，且
            // get_configuration 失败被 matches! 静默吞掉：
            // 若那步失败、mode 停在 NULL，start/scan 就会回
            // ESP_FAIL（-1）且无从定位。现：读失败带步骤名
            // 报错；非 Client（None/AP/Mixed）一律强制 set
            // Client 默认配置，保证 mode=STA。日志只打变体
            // 名，不打 Configuration 本体（可能含密码）。
            match radio.wifi.get_configuration() {
                Ok(Configuration::Client(_)) => {
                    log::info!("wifi: step=get_config ok mode=STA");
                }
                Ok(other) => {
                    let kind = match other {
                        Configuration::None => "None",
                        Configuration::AccessPoint(_) => "AP",
                        Configuration::Mixed(..) => "Mixed",
                        Configuration::Client(_) => unreachable!(),
                    };
                    log::info!("wifi: step=get_config ok mode={kind}, forcing STA");
                    radio
                        .wifi
                        .set_configuration(&Configuration::Client(ClientConfiguration::default()))
                        .map_err(|e| StepError::new("set_config", e))?;
                    log::info!("wifi: step=set_config ok (STA default)");
                }
                Err(e) => return Err(StepError::new("get_config", e)),
            }
            radio.wifi.start().map_err(|e| StepError::new("start", e))?;
            log::info!("wifi: step=start ok free_internal={}", free_internal_heap());
            // esp_wifi_start 是异步的：STA 接口真正起来以
            // StaStarted 事件为准（BlockingWifi::start 同样
            // 等 is_started）。不等就立刻 scan/connect，
            // 驱动会拒绝（scan_start 回 ESP_FAIL 即
            // 「station not started」，IDF 文档）。直接等
            // is_sta_started（不经 is_started 的 AP 分支），
            // 上限 3 秒；睡眠用 vTaskDelay 阻塞式，
            // 不用 std sleep 忙等（task_wdt 教训）。
            let wait_start = Instant::now();
            loop {
                match radio.wifi.driver().is_sta_started() {
                    Ok(true) => break,
                    Ok(false) => {
                        if wait_start.elapsed() > Duration::from_secs(3) {
                            log::error!(
                                "wifi: step=wait_sta timeout after 3s sta_enabled={:?}",
                                radio.wifi.driver().is_sta_enabled()
                            );
                            return Err(StepError::code("wait_sta", sys::ESP_ERR_TIMEOUT));
                        }
                        crate::util::freertos_delay_ms(10);
                    }
                    Err(e) => return Err(StepError::new("wait_sta", e)),
                }
            }
            log::info!(
                "wifi: step=wait_sta ok STA started in {}ms",
                wait_start.elapsed().as_millis()
            );
            // 国家码 CN + 关 modem 省电都移到 STA 启动之后：
            // 旧顺序在 esp_wifi_start 之前调 set_ps（驱动未
            // 启动时该调用语义未定，是 -1 嫌疑之一），
            // set_country_code 同理。两步失败只记日志不拦
            // 扫描（国家码失败只是少扫 12/13 信道，省电
            // 失败只是弱信号可能漏 AP），但 ret 码必须
            // 进日志，下次对表不用猜。
            let country = c"CN";
            let ret = unsafe { sys::esp_wifi_set_country_code(country.as_ptr(), false) };
            if ret != sys::ESP_OK {
                log::warn!("wifi: step=set_country CN failed code={ret} (continuing)");
            } else {
                log::info!("wifi: step=set_country ok CN");
            }
            let ret = unsafe { sys::esp_wifi_set_ps(sys::wifi_ps_type_t_WIFI_PS_NONE) };
            if ret != sys::ESP_OK {
                log::warn!("wifi: step=set_ps NONE failed code={ret} (continuing)");
            } else {
                log::info!("wifi: step=set_ps ok NONE");
            }
            radio.started = true;
        }
        Ok(radio)
    }

    /// 轮询射频事件：扫描完成 / 连接成败 / 已连接掉线。
    /// 先在 radio 借用内收集结果、释放借用，再回喂状态机，
    /// 避免与 `self.execute` 的可变借用冲突。
    fn poll_radio(&mut self) {
        enum PollOutcome {
            None,
            ScanResults(Vec<WifiNetwork>),
            ScanError(String),
            ConnectResult(core::result::Result<(), WifiFailReason>),
            ConnectionLost,
        }
        let outcome = {
            let Some(radio) = self.radio.as_mut() else {
                return;
            };
            if radio.scanning {
                match radio.wifi.is_scan_done() {
                    Ok(true) => {
                        radio.scanning = false;
                        let event_info = *radio.scan_done_info.lock().unwrap();
                        match radio.wifi.get_scan_result() {
                            Ok(results) => {
                                log::info!(
                                    "wifi: scan done, {} APs (event={event_info:?})",
                                    results.len()
                                );
                                for ap in &results {
                                    log::info!(
                                        "wifi:   AP ssid={} rssi={} ch={} auth={:?}",
                                        ap.ssid,
                                        ap.signal_strength,
                                        ap.channel,
                                        ap.auth_method
                                    );
                                }
                                PollOutcome::ScanResults(
                                    results.iter().map(network_from_ap).collect(),
                                )
                            }
                            Err(e) => {
                                log::error!(
                                    "wifi: get_scan_result failed: {e:?} code={} event={event_info:?}",
                                    e.code()
                                );
                                PollOutcome::ScanError(format!(
                                    "扫描失败：get_result 错误{}，请重试",
                                    e.code()
                                ))
                            }
                        }
                    }
                    Ok(false) => PollOutcome::None,
                    Err(e) => {
                        log::warn!("wifi: is_scan_done failed: {e:?}");
                        PollOutcome::None
                    }
                }
            } else if radio.connecting {
                let reason = radio.disconnect_reason.lock().unwrap().take();
                if let Some(reason) = reason {
                    radio.connecting = false;
                    radio.connect_deadline = None;
                    let fail = fail_reason_from_disconnect(reason);
                    log::warn!("wifi: connect failed, disconnect reason={reason} -> {fail:?}");
                    PollOutcome::ConnectResult(Err(fail))
                } else {
                    match radio.wifi.is_up() {
                        Ok(true) => {
                            radio.connecting = false;
                            radio.connect_deadline = None;
                            log::info!(
                                "wifi: connected, ip={:?}",
                                radio.wifi.sta_netif().get_ip_info().map(|info| info.ip)
                            );
                            PollOutcome::ConnectResult(Ok(()))
                        }
                        Ok(false) => {
                            if radio
                                .connect_deadline
                                .is_some_and(|deadline| Instant::now() >= deadline)
                            {
                                radio.connecting = false;
                                radio.connect_deadline = None;
                                log::warn!("wifi: connect timeout after {CONNECT_TIMEOUT:?}");
                                // 先断开再回报失败：状态机会产出
                                // RadioOff，但驱动内部的连接尝试
                                // 要先停掉。
                                let _ = radio.wifi.disconnect();
                                PollOutcome::ConnectResult(Err(WifiFailReason::Timeout))
                            } else {
                                PollOutcome::None
                            }
                        }
                        Err(e) => {
                            log::warn!("wifi: is_up failed: {e:?}");
                            PollOutcome::None
                        }
                    }
                }
            } else if self.flow.connected_ssid().is_some() && radio.started {
                // 已连接后 AP 掉线：状态机没有「连接丢失」事件，
                // 暂用 disconnect() 收敛到 Idle+关射频，至少 UI
                // 不再假装连着；TODO 给 reader-core 加
                // connection-lost 事件后改成带提示的失败态。
                // TODO(上板验证): is_connected 的事件镜像在
                // stop/start 后是否会误报。
                match radio.wifi.is_connected() {
                    Ok(false) => PollOutcome::ConnectionLost,
                    Ok(true) => PollOutcome::None,
                    Err(e) => {
                        log::warn!("wifi: is_connected failed: {e:?}");
                        PollOutcome::None
                    }
                }
            } else {
                PollOutcome::None
            }
        };
        let actions = match outcome {
            PollOutcome::None => return,
            PollOutcome::ScanResults(networks) => self.flow.on_scan_results(networks),
            PollOutcome::ScanError(message) => self.flow.on_scan_error(message),
            PollOutcome::ConnectResult(result) => self.flow.on_connect_result(result),
            PollOutcome::ConnectionLost => {
                log::warn!("wifi: connection lost (AP gone?), disconnecting");
                self.flow.disconnect()
            }
        };
        self.execute(actions);
    }
}

/// 扫描结果 → reader-core 模型。auth_method 为 None 表示驱动
/// 认不出加密方式，按 Unknown 处理（仍可输密码尝试）。
fn network_from_ap(ap: &AccessPointInfo) -> WifiNetwork {
    WifiNetwork {
        ssid: ap.ssid.to_string(),
        rssi_dbm: i16::from(ap.signal_strength),
        security: match ap.auth_method {
            Some(AuthMethod::None) => WifiSecurity::Open,
            Some(AuthMethod::WEP) => WifiSecurity::Wep,
            // WPA(1) 与 WPA/WPA2 混合在列表里统一标 WPA2：
            // reader-core 没有 WPA1 档位，密码校验规则相同。
            Some(AuthMethod::WPA | AuthMethod::WPA2Personal | AuthMethod::WPAWPA2Personal) => {
                WifiSecurity::Wpa2
            }
            Some(AuthMethod::WPA3Personal) => WifiSecurity::Wpa3,
            Some(AuthMethod::WPA2WPA3Personal) => WifiSecurity::Wpa2Wpa3,
            // 企业版/WAPI 本阅读器不支持，标 Unknown 让用户
            // 至少能尝试（大概率失败，失败原因会如实回报）。
            Some(AuthMethod::WPA2Enterprise | AuthMethod::WAPIPersonal) | None => {
                WifiSecurity::Unknown
            }
        },
        channel: ap.channel,
    }
}

/// 凭据 → esp-idf 客户端配置。
///
/// `auth_method` 在 IDF 里是扫描阈值（threshold.authmode，
/// 最低可接受加密方式），不是精确指定：所以混合模式与
/// Unknown 都给 WPA2 下限，驱动按 AP 实际能力协商；只有
/// WPA3-only 必须给 WPA3 下限 + PMF capable，否则握手被拒。
/// TODO(上板验证): WPA3 / WPA2-WPA3 混合 AP 实连确认。
fn client_configuration(credentials: &WifiCredentials) -> Result<ClientConfiguration> {
    let auth_method = match credentials.security {
        WifiSecurity::Open => AuthMethod::None,
        WifiSecurity::Wep => AuthMethod::WEP,
        WifiSecurity::Wpa3 => AuthMethod::WPA3Personal,
        WifiSecurity::Wpa2 | WifiSecurity::Wpa2Wpa3 | WifiSecurity::Unknown => {
            AuthMethod::WPA2Personal
        }
    };
    // heapless String 容量：SSID 32 字节、密码 64 字节。密码
    // 经英文键盘输入必为 ASCII 且 ≤63 字符（状态机校验），
    // 字节数不会超；超了说明数据损坏，报错而不是截断连接。
    let ssid = credentials
        .ssid
        .as_str()
        .try_into()
        .map_err(|_| sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>())?;
    let password = credentials
        .password
        .as_str()
        .try_into()
        .map_err(|_| sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>())?;
    Ok(ClientConfiguration {
        ssid,
        auth_method,
        password,
        // PMF capable（不强制）：WPA3 需要，WPA2 AP 不受影响。
        pmf_cfg: PmfConfiguration::Capable { required: false },
        ..Default::default()
    })
}

/// StaDisconnected reason 码 → 状态机失败原因。码表来自 IDF
/// `wifi_err_reason_t`（bindings 已对表）。错密码在 IDF 里
/// 表现为 AUTH_FAIL 或四次握手超时，归 WrongPassword 让
/// UI 提示检查密码而不是干等重试。
fn fail_reason_from_disconnect(reason: u16) -> WifiFailReason {
    match u32::from(reason) {
        sys::wifi_err_reason_t_WIFI_REASON_AUTH_FAIL
        | sys::wifi_err_reason_t_WIFI_REASON_4WAY_HANDSHAKE_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_HANDSHAKE_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_MIC_FAILURE => WifiFailReason::WrongPassword,
        sys::wifi_err_reason_t_WIFI_REASON_NO_AP_FOUND => WifiFailReason::ApNotFound,
        sys::wifi_err_reason_t_WIFI_REASON_BEACON_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_TIMEOUT
        | sys::wifi_err_reason_t_WIFI_REASON_ASSOC_FAIL
        | sys::wifi_err_reason_t_WIFI_REASON_CONNECTION_FAIL => WifiFailReason::Timeout,
        _ => WifiFailReason::Other,
    }
}

// ---- NVS 凭据/服务器地址（明文，理由见模块头）----

fn load_credentials() -> Option<WifiCredentials> {
    match get_blob(KEY_WIFI_CREDENTIALS) {
        Ok(Some(bytes)) => match WifiCredentials::decode(&bytes) {
            Some(credentials) => Some(credentials),
            None => {
                log::warn!("wifi: stored credentials corrupt, ignoring");
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            log::warn!("wifi: load credentials failed: {e:?}");
            None
        }
    }
}

fn save_credentials(credentials: &WifiCredentials) -> Result<()> {
    let bytes = credentials
        .encode()
        .ok_or_else(sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>)?;
    set_blob(KEY_WIFI_CREDENTIALS, &bytes)
}

fn load_server_address() -> Option<String> {
    match get_blob(KEY_SYNC_SERVER) {
        Ok(Some(bytes)) => match core::str::from_utf8(&bytes) {
            Ok(text) => match validate_server_address(text) {
                Ok(address) => Some(address),
                Err(_) => {
                    log::warn!("wifi: stored server address invalid, ignoring");
                    None
                }
            },
            Err(_) => {
                log::warn!("wifi: stored server address not UTF-8, ignoring");
                None
            }
        },
        Ok(None) => None,
        Err(e) => {
            log::warn!("wifi: load server address failed: {e:?}");
            None
        }
    }
}

fn save_server_address(address: &str) -> Result<()> {
    set_blob(KEY_SYNC_SERVER, address.as_bytes())
}

/// 读 NVS blob。无 key/命名空间返回 None；长度先探后读，
/// 上限 256 字节（凭据编码最长 4+32+63=99，地址 ≤128 字符，
/// 超限视为损坏数据拒绝，避免按损坏长度分配）。
pub(crate) fn get_blob(key: &core::ffi::CStr) -> Result<Option<Vec<u8>>> {
    const MAX_BLOB_LEN: usize = 256;
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        let ret = sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READONLY,
            &mut handle,
        );
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;
        let mut len: usize = 0;
        let ret = sys::nvs_get_blob(handle, key.as_ptr(), core::ptr::null_mut(), &mut len);
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            sys::nvs_close(handle);
            return Ok(None);
        }
        if ret != sys::ESP_OK {
            sys::nvs_close(handle);
            check(ret)?;
            unreachable!("check() only returns Ok for ESP_OK");
        }
        if len > MAX_BLOB_LEN {
            sys::nvs_close(handle);
            log::warn!("wifi: NVS blob too long ({len}B), ignoring");
            return Ok(None);
        }
        let mut bytes = vec![0u8; len];
        let ret = sys::nvs_get_blob(
            handle,
            key.as_ptr(),
            bytes.as_mut_ptr() as *mut core::ffi::c_void,
            &mut len,
        );
        sys::nvs_close(handle);
        check(ret)?;
        bytes.truncate(len);
        Ok(Some(bytes))
    }
}

/// 写 NVS blob 并 commit（凭据/地址丢了要重输，commit 语义
/// 与 bookmark 一致，不赌 EspNvs 包装的自动 commit 行为）。
pub(crate) fn set_blob(key: &core::ffi::CStr, bytes: &[u8]) -> Result<()> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        check(sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        ))?;
        let ret = sys::nvs_set_blob(
            handle,
            key.as_ptr(),
            bytes.as_ptr() as *const core::ffi::c_void,
            bytes.len(),
        );
        if ret != sys::ESP_OK {
            sys::nvs_close(handle);
            return check(ret);
        }
        let ret = sys::nvs_commit(handle);
        sys::nvs_close(handle);
        check(ret)
    }
}
