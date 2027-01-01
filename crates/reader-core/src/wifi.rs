//! Wi-Fi 连接流程逻辑：扫描列表 -> 选 SSID -> 英文键盘输密码 ->
//! 连接状态（连接中/成功/失败重试）。
//!
//! 纯逻辑层：本模块只做状态机与数据模型，产出 [`WifiAction`]
//! 给固件执行（真正开射频扫描/连接/写 NVS 的是固件 esp-idf 层）。
//! sim 用假数据驱动同一状态机渲染各屏，保证画的与固件跑的是
//! 同一套状态转移。
//!
//! # 扫描策略（省电优先）
//!
//! - **不自动扫描**：构造与进入 Wi-Fi 屏都不开射频，只有用户
//!   手动点「扫描」才扫一次。阅读器大部分时间离线看书，射频
//!   是整机最耗电的部分之一，不能为「列表随时最新」常开。
//! - **单次扫描有时长上限**：默认 30 秒，可在设置里改
//!   （[`crate::settings::Settings::wifi_scan_timeout_secs`]，
//!   持久化在 settings 打包里）。超时由 [`WifiFlow::tick`] 判定，
//!   产出停扫描+关射频动作，保留上次列表。
//! - **扫完立刻停射频**：拿到结果、取消、超时都关射频；输密码
//!   期间射频也是关的（打字慢，没必要陪着耗电），点确认连接时
//!   才重新打开。射频只在扫描中/连接中/已连接时开着，
//!   [`WifiFlow::radio_on`] 是这条规则的单一真相源。
//! - **扫描中可取消**：取消后迟到的扫描结果被忽略，避免列表
//!   在用户已经放弃后突然跳变。
//!
//! # 凭据存储（明文，刻意为之）
//!
//! [`WifiCredentials`] 含 SSID + 明文密码，固件存 NVS 时也是
//! 明文。原因：连接时必须拿出原始口令做 WPA 握手，hash 存了
//! 没法用（与 PIN 只存 hash 的道理相反）。风险：能读出 Flash
//! 的人能看到 Wi-Fi 密码。缓解手段（ESP32-S3 的 NVS 加密/
//! Flash 加密）留待固件阶段评估，本层只负责编解码格式；
//! UI 与日志里绝不回显已保存密码（键盘预填也走圆点掩码）。

use alloc::string::String;
use alloc::vec::Vec;

use crate::keyboard::{TextInput, TextInputOutcome, TextKey, MAX_SERVER_ADDRESS_CHARS};
use crate::num_input::Rect;
use crate::settings::normalize_wifi_scan_timeout_secs;

/// SSID 最大字节数（802.11 标准上限 32 字节）。
pub const MAX_SSID_BYTES: usize = 32;
/// 扫描结果最多保留条数：再多一屏翻不完，信号最弱的直接丢。
pub const MAX_SCAN_RESULTS: usize = 20;
/// Wi-Fi 列表行高（px，40 ≈6.1mm，与书架/目录同一口径）。
pub const WIFI_ROW_HEIGHT_PX: u16 = 48;
/// Wi-Fi 列表一屏可见行数（布局推导见 [`wifi_row_rect`]）。
pub const WIFI_VISIBLE_ROWS: usize = 6;

/// 扫描按钮区域（高 40px）：未扫描时标签「扫描」，扫描中变
/// 「取消扫描」并显示已用/上限秒数，同一个按钮两种语义，
/// 用户不用找取消键在哪。
pub fn wifi_scan_button_rect() -> Rect {
    Rect::new(12, 40, 296, 48)
}

/// 第 `visible_index` 行（0 起，一屏内）的区域：列表从 y=82 起，
/// 7 行 × 40px 到 y=362，下方留给底部按钮行。
pub fn wifi_row_rect(visible_index: usize) -> Rect {
    Rect::new(
        12,
        100 + visible_index as u16 * (WIFI_ROW_HEIGHT_PX + 6),
        296,
        WIFI_ROW_HEIGHT_PX,
    )
}

/// 列表屏底部左按钮「返回」（高 40px）。
pub fn wifi_back_button_rect() -> Rect {
    Rect::new(12, 424, 144, 48)
}

/// 列表屏底部右按钮「服务器地址」（高 40px，进同步服务器输入）。
pub fn wifi_server_button_rect() -> Rect {
    Rect::new(164, 424, 144, 48)
}

/// 连接状态屏（连接中/成功/失败）的纵向大按钮：第 `index` 个，
/// 从 y=260 起每行 40px、间距 8px，最多放 3 个到 y=396。
pub fn wifi_status_button_rect(index: usize) -> Rect {
    Rect::new(12, 252 + index as u16 * 60, 296, 48)
}

/// 列表命中测试：点中第几条网络（已算滚动偏移）。点在行间
/// 分隔线/列表外返回 `None`。
pub fn wifi_row_at(x: u16, y: u16, scroll_offset: usize, total: usize) -> Option<usize> {
    (0..WIFI_VISIBLE_ROWS)
        .find(|&visible| wifi_row_rect(visible).contains(x, y))
        .map(|visible| scroll_offset + visible)
        .filter(|&index| index < total)
}

/// 网络加密方式。数值编码是凭据存储格式的一部分，只追加不重排。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WifiSecurity {
    Open,
    Wep,
    Wpa2,
    Wpa3,
    Wpa2Wpa3,
    /// 扫描结果里认不出的加密方式：仍允许输密码尝试连接，
    /// 校验按 WPA 口令规则走。
    #[default]
    Unknown,
}

impl WifiSecurity {
    /// 列表行里显示的短标签。
    pub fn label(&self) -> &'static str {
        match self {
            WifiSecurity::Open => "开放",
            WifiSecurity::Wep => "WEP",
            WifiSecurity::Wpa2 => "WPA2",
            WifiSecurity::Wpa3 => "WPA3",
            WifiSecurity::Wpa2Wpa3 => "WPA2/3",
            WifiSecurity::Unknown => "加密",
        }
    }

    pub fn is_open(&self) -> bool {
        matches!(self, WifiSecurity::Open)
    }

    fn code(&self) -> u8 {
        match self {
            WifiSecurity::Open => 0,
            WifiSecurity::Wep => 1,
            WifiSecurity::Wpa2 => 2,
            WifiSecurity::Wpa3 => 3,
            WifiSecurity::Wpa2Wpa3 => 4,
            WifiSecurity::Unknown => 5,
        }
    }

    fn from_code(code: u8) -> Option<Self> {
        Some(match code {
            0 => WifiSecurity::Open,
            1 => WifiSecurity::Wep,
            2 => WifiSecurity::Wpa2,
            3 => WifiSecurity::Wpa3,
            4 => WifiSecurity::Wpa2Wpa3,
            5 => WifiSecurity::Unknown,
            _ => return None,
        })
    }
}

/// 一条扫描到的网络。固件把 esp-idf 扫描结果转成这个模型喂进来。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiNetwork {
    pub ssid: String,
    /// 信号强度 dBm（负数，越接近 0 越强）。
    pub rssi_dbm: i16,
    pub security: WifiSecurity,
    /// 信道号，0 = 未知。
    pub channel: u8,
}

impl WifiNetwork {
    /// 信号格数 0..=4，列表里画格子用。阈值按经验值：
    /// -50 以上满格，-80 以下基本连不上。
    pub fn signal_bars(&self) -> u8 {
        match self.rssi_dbm {
            -50..=0 => 4,
            -60..=-51 => 3,
            -70..=-61 => 2,
            -80..=-71 => 1,
            _ => 0,
        }
    }
}

/// 已保存/待连接的凭据：SSID + 明文密码（存储口径见模块文档）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WifiCredentials {
    pub ssid: String,
    pub password: String,
    pub security: WifiSecurity,
}

impl WifiCredentials {
    /// 编码成 NVS 字节串：`version(1) | security(1) |
    /// ssid_len(1) | ssid | password_len(1) | password`。
    /// SSID 超 32 字节或密码超 63 字符返回 `None`，绝不截断——
    /// 截断的凭据存下去只会连接失败还查不出原因。
    pub fn encode(&self) -> Option<Vec<u8>> {
        if self.ssid.len() > MAX_SSID_BYTES || self.password.chars().count() > 63 {
            return None;
        }
        let mut bytes = Vec::with_capacity(4 + self.ssid.len() + self.password.len());
        bytes.push(1); // version
        bytes.push(self.security.code());
        bytes.push(self.ssid.len() as u8);
        bytes.extend_from_slice(self.ssid.as_bytes());
        bytes.push(self.password.len() as u8);
        bytes.extend_from_slice(self.password.as_bytes());
        Some(bytes)
    }

    /// 解码 NVS 字节串。任何长度/版本/UTF-8 不对都返回 `None`，
    /// 固件按「无已保存网络」处理，绝不拿损坏数据去连接。
    pub fn decode(bytes: &[u8]) -> Option<Self> {
        let (&version, rest) = bytes.split_first()?;
        if version != 1 {
            return None;
        }
        let (&security_code, rest) = rest.split_first()?;
        let security = WifiSecurity::from_code(security_code)?;
        let (&ssid_len, rest) = rest.split_first()?;
        let ssid_len = usize::from(ssid_len);
        if ssid_len > MAX_SSID_BYTES || rest.len() < ssid_len + 1 {
            return None;
        }
        let ssid = core::str::from_utf8(&rest[..ssid_len]).ok()?.into();
        let password_len = usize::from(rest[ssid_len]);
        let password_bytes = &rest[ssid_len + 1..];
        if password_bytes.len() != password_len {
            return None;
        }
        let password: String = core::str::from_utf8(password_bytes).ok()?.into();
        if password.chars().count() > 63 {
            return None;
        }
        Some(Self {
            ssid,
            password,
            security,
        })
    }
}

/// 密码格式校验失败原因（连接前先拦下明显输错的，省一次注定
/// 失败的连接尝试与等待）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PasswordError {
    Empty,
    /// WPA 口令至少 8 字符。
    TooShort {
        min: usize,
    },
    TooLong {
        max: usize,
    },
    /// WEP 密钥只能是 5/13 字符 ASCII 或 10/26 位十六进制。
    WepFormat,
}

impl PasswordError {
    /// 显示在键盘错误行的中文提示。
    pub fn message(&self) -> String {
        match self {
            PasswordError::Empty => String::from("请输入密码"),
            PasswordError::TooShort { min } => {
                alloc::format!("密码至少 {min} 位，请检查")
            }
            PasswordError::TooLong { max } => {
                alloc::format!("密码最多 {max} 位，请检查")
            }
            PasswordError::WepFormat => String::from("WEP 密钥应为 5/13 位字符或 10/26 位十六进制"),
        }
    }
}

/// 按加密方式校验密码格式。开放网络不校验（空密码直连）；
/// WPA2/3 与未知加密按 WPA 口令 8..=63 字符。
pub fn validate_password(security: WifiSecurity, password: &str) -> Result<(), PasswordError> {
    let len = password.chars().count();
    match security {
        WifiSecurity::Open => Ok(()),
        WifiSecurity::Wep => {
            let hex_ok =
                (len == 10 || len == 26) && password.chars().all(|c| c.is_ascii_hexdigit());
            if len == 5 || len == 13 || hex_ok {
                Ok(())
            } else if len == 0 {
                Err(PasswordError::Empty)
            } else {
                Err(PasswordError::WepFormat)
            }
        }
        WifiSecurity::Wpa2
        | WifiSecurity::Wpa3
        | WifiSecurity::Wpa2Wpa3
        | WifiSecurity::Unknown => {
            if len == 0 {
                Err(PasswordError::Empty)
            } else if len < 8 {
                Err(PasswordError::TooShort { min: 8 })
            } else if len > 63 {
                Err(PasswordError::TooLong { max: 63 })
            } else {
                Ok(())
            }
        }
    }
}

/// 同步服务器地址校验失败原因。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerAddressError {
    Empty,
    ContainsSpace,
    TooLong { max: usize },
}

impl ServerAddressError {
    pub fn message(&self) -> String {
        match self {
            ServerAddressError::Empty => String::from("请输入服务器地址"),
            ServerAddressError::ContainsSpace => String::from("服务器地址不能含空格"),
            ServerAddressError::TooLong { max } => {
                alloc::format!("服务器地址最多 {max} 字符")
            }
        }
    }
}

/// 校验并归一同步服务器地址：去首尾空白（键盘空格键误触的
/// 常见来源），内部不许有空白，长度有上限。不强制带
/// `http://` 前缀——固件对接时再决定默认协议，这里只拦
/// 明显输错的。返回值是应存 NVS 的归一后地址。
pub fn validate_server_address(input: &str) -> Result<String, ServerAddressError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(ServerAddressError::Empty);
    }
    if trimmed.chars().any(|c| c.is_whitespace()) {
        return Err(ServerAddressError::ContainsSpace);
    }
    if trimmed.chars().count() > MAX_SERVER_ADDRESS_CHARS {
        return Err(ServerAddressError::TooLong {
            max: MAX_SERVER_ADDRESS_CHARS,
        });
    }
    Ok(String::from(trimmed))
}

/// 同步服务器地址的输入法实例：复用英文键盘（明文显示），
/// 预填当前地址。确认后用 [`validate_server_address`] 校验。
pub fn server_address_keyboard(current: Option<&str>) -> TextInput {
    TextInput::server_address(current.unwrap_or(""))
}

/// 连接失败原因（固件把 esp-idf 错误归类后喂进来）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiFailReason {
    WrongPassword,
    Timeout,
    ApNotFound,
    Other,
}

impl WifiFailReason {
    pub fn message(&self) -> &'static str {
        match self {
            WifiFailReason::WrongPassword => "密码错误，请检查后重试",
            WifiFailReason::Timeout => "连接超时，请靠近路由器重试",
            WifiFailReason::ApNotFound => "找不到该网络，可能已不在范围内",
            WifiFailReason::Other => "连接失败，请重试",
        }
    }
}

/// Wi-Fi 流程状态。绘制哪一屏由它决定：
/// Idle/Scanning = 列表屏，EnteringPassword = 键盘屏，
/// Connecting/Connected/Failed = 连接状态屏。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiState {
    /// 列表屏，射频关（除非已连接着某个网络，见 `connected_ssid`）。
    Idle,
    Scanning,
    EnteringPassword,
    Connecting,
    Connected,
    Failed,
}

/// 给固件执行的动作。含密码的动作（Connect/SaveCredentials）
/// 绝不许打进日志。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WifiAction {
    /// 开射频扫一次，`timeout_ms` 内没结果固件应停扫并回报
    /// （状态机 tick 也会判定超时，双保险）。
    StartScan { timeout_ms: u32 },
    /// 停掉正在进行的扫描。
    StopScan,
    /// 关射频省电（扫完/取消/超时/失败/断开后）。
    RadioOff,
    /// 用这组凭据连接（开射频）。
    Connect(WifiCredentials),
    /// 连接成功，把凭据存 NVS（明文，见模块文档）。
    /// 只在成功后才发，错密码不落盘覆盖旧的对的。
    SaveCredentials(WifiCredentials),
    /// 断开当前连接。
    Disconnect,
}

/// Wi-Fi 连接流程状态机。
#[derive(Debug, Clone)]
pub struct WifiFlow {
    state: WifiState,
    networks: Vec<WifiNetwork>,
    scroll_offset: usize,
    /// 正在输密码/连接/失败重试的目标 SSID。
    selected_ssid: Option<String>,
    selected_security: WifiSecurity,
    keyboard: Option<TextInput>,
    /// 待连接/失败待重试的凭据（成功后转正为 saved）。
    pending: Option<WifiCredentials>,
    saved: Option<WifiCredentials>,
    connected_ssid: Option<String>,
    fail_reason: Option<WifiFailReason>,
    /// 列表屏/键盘屏的提示或错误行文本（如扫描超时、密码太短）。
    notice: Option<String>,
    scan_timeout_secs: u16,
    scan_elapsed_ms: u32,
    radio_on: bool,
}

impl WifiFlow {
    /// 新建流程：Idle、射频关、不自动扫描。`scan_timeout_secs`
    /// 来自设置（归一规则见 settings），`saved` 是 NVS 里已保存
    /// 的凭据（没有则 `None`）。
    pub fn new(scan_timeout_secs: u16, saved: Option<WifiCredentials>) -> Self {
        Self {
            state: WifiState::Idle,
            networks: Vec::new(),
            scroll_offset: 0,
            selected_ssid: None,
            selected_security: WifiSecurity::Unknown,
            keyboard: None,
            pending: None,
            saved,
            connected_ssid: None,
            fail_reason: None,
            notice: None,
            scan_timeout_secs: normalize_wifi_scan_timeout_secs(scan_timeout_secs),
            scan_elapsed_ms: 0,
            radio_on: false,
        }
    }

    pub fn state(&self) -> WifiState {
        self.state
    }

    pub fn networks(&self) -> &[WifiNetwork] {
        &self.networks
    }

    pub fn scroll_offset(&self) -> usize {
        self.scroll_offset
    }

    /// 射频是否应开着。固件以此为准对齐硬件状态：
    /// 只有扫描中/连接中/已连接时为真。
    pub fn radio_on(&self) -> bool {
        self.radio_on
    }

    pub fn scan_timeout_secs(&self) -> u16 {
        self.scan_timeout_secs
    }

    pub fn scan_timeout_ms(&self) -> u32 {
        u32::from(self.scan_timeout_secs) * 1000
    }

    /// 本次扫描已用时（扫描按钮上显示「已用 x / 上限 y 秒」）。
    pub fn scan_elapsed_ms(&self) -> u32 {
        self.scan_elapsed_ms
    }

    pub fn selected_ssid(&self) -> Option<&str> {
        self.selected_ssid.as_deref()
    }

    pub fn connected_ssid(&self) -> Option<&str> {
        self.connected_ssid.as_deref()
    }

    pub fn saved_ssid(&self) -> Option<&str> {
        self.saved.as_ref().map(|c| c.ssid.as_str())
    }

    pub fn is_saved(&self, ssid: &str) -> bool {
        self.saved_ssid() == Some(ssid)
    }

    pub fn is_connected(&self, ssid: &str) -> bool {
        self.connected_ssid() == Some(ssid)
    }

    pub fn fail_reason(&self) -> Option<WifiFailReason> {
        self.fail_reason
    }

    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// 输密码中的键盘（EnteringPassword 时有值），绘制/命中用。
    pub fn keyboard(&self) -> Option<&TextInput> {
        self.keyboard.as_ref()
    }

    /// 设置页改了扫描时长后同步进来。扫描进行中改小到已超时
    /// 的话，下一次 tick 立刻判定超时停扫。
    pub fn set_scan_timeout_secs(&mut self, secs: u16) {
        self.scan_timeout_secs = normalize_wifi_scan_timeout_secs(secs);
    }

    /// 手动点「扫描」：只在列表屏（Idle/Failed 回列表后）且未
    /// 连接时有效。已连接时先断开再扫，避免扫描把现有连接
    /// 冲掉（esp-idf 扫描期间连接会抖动）。
    pub fn start_scan(&mut self) -> Vec<WifiAction> {
        if self.state != WifiState::Idle || self.connected_ssid.is_some() {
            return Vec::new();
        }
        self.state = WifiState::Scanning;
        self.scan_elapsed_ms = 0;
        self.notice = None;
        self.radio_on = true;
        alloc::vec![WifiAction::StartScan {
            timeout_ms: self.scan_timeout_ms(),
        }]
    }

    /// 扫描中点「取消扫描」：停扫关射频，保留上次列表。
    pub fn cancel_scan(&mut self) -> Vec<WifiAction> {
        if self.state != WifiState::Scanning {
            return Vec::new();
        }
        self.state = WifiState::Idle;
        self.radio_on = false;
        self.notice = Some(String::from("已取消扫描"));
        alloc::vec![WifiAction::StopScan, WifiAction::RadioOff]
    }

    /// 周期 tick（固件每 250ms~1s 喂一次增量）：判定扫描超时。
    /// 超时停扫关射频、保留上次列表并给出提示——扫不到不等于
    /// 列表清零，用户可能还想点上次的网络。
    pub fn tick(&mut self, delta_ms: u32) -> Vec<WifiAction> {
        if self.state != WifiState::Scanning {
            return Vec::new();
        }
        self.scan_elapsed_ms = self.scan_elapsed_ms.saturating_add(delta_ms);
        if self.scan_elapsed_ms >= self.scan_timeout_ms() {
            self.state = WifiState::Idle;
            self.radio_on = false;
            self.notice = Some(alloc::format!(
                "扫描超时（{} 秒），请重试",
                self.scan_timeout_secs
            ));
            alloc::vec![WifiAction::StopScan, WifiAction::RadioOff]
        } else {
            Vec::new()
        }
    }

    /// 固件回报扫描结果：去重（同 SSID 留信号最强）、过滤隐藏
    /// 网络（空 SSID 没法选）、按信号降序、截到上限。随后立刻
    /// 关射频。非扫描状态下迟到的结果直接忽略。
    pub fn on_scan_results(&mut self, results: Vec<WifiNetwork>) -> Vec<WifiAction> {
        if self.state != WifiState::Scanning {
            return Vec::new();
        }
        let mut deduped: Vec<WifiNetwork> = Vec::new();
        for network in results {
            if network.ssid.is_empty() {
                continue;
            }
            match deduped.iter_mut().find(|n| n.ssid == network.ssid) {
                Some(existing) => {
                    if network.rssi_dbm > existing.rssi_dbm {
                        *existing = network;
                    }
                }
                None => deduped.push(network),
            }
        }
        deduped.sort_by_key(|n| core::cmp::Reverse(n.rssi_dbm));
        deduped.truncate(MAX_SCAN_RESULTS);
        self.notice = if deduped.is_empty() {
            // ESP32-S3 只有 2.4GHz 射频：家里路由器若只开
            // 5GHz（或双频合一但 2.4G 关了）必然扫不到，
            // 提示里明说，免得用户以为机器坏了。
            Some(String::from("未找到2.4GHz网络，请靠近路由器"))
        } else {
            None
        };
        self.networks = deduped;
        self.scroll_offset = 0;
        self.state = WifiState::Idle;
        // 扫完停射频省电：列表已经拿到，射频没有继续开的理由。
        self.radio_on = false;
        alloc::vec![WifiAction::RadioOff]
    }

    /// 固件回报扫描启动/取结果失败（驱动错误码已由固件
    /// 翻成人话）：停扫关射频、保留上次列表、屏上明示真实
    /// 原因。不要冒充「扫描超时」——真机扫不到时用户和
    /// 日志都需要真原因才能定位（射频未就绪/驱动报错等）。
    pub fn on_scan_error(&mut self, message: String) -> Vec<WifiAction> {
        if self.state != WifiState::Scanning {
            return Vec::new();
        }
        self.state = WifiState::Idle;
        self.radio_on = false;
        self.notice = Some(message);
        alloc::vec![WifiAction::RadioOff]
    }

    /// 列表滚动（行数增量，正负都可），钳制在合法偏移内。
    pub fn scroll_by(&mut self, delta_rows: i32) {
        let max_offset = self.networks.len().saturating_sub(WIFI_VISIBLE_ROWS);
        let next = self.scroll_offset as i64 + i64::from(delta_rows);
        self.scroll_offset = next.clamp(0, max_offset as i64) as usize;
    }

    /// 点选一条网络：开放网络直接连接；加密网络进键盘输密码
    /// （已保存过则预填密码、圆点掩码，用户点确认即可，也可
    /// 改完再确认——比「点已保存网络直接连」多一次确认，但
    /// 密码可改的路径不用另设长按手势）。
    pub fn select_network(&mut self, index: usize) -> Vec<WifiAction> {
        if self.state != WifiState::Idle {
            return Vec::new();
        }
        let Some(network) = self.networks.get(index).cloned() else {
            return Vec::new();
        };
        if self.is_connected(&network.ssid) {
            // 点已连接的网络直接回连接状态屏，不重复连接。
            self.selected_ssid = Some(network.ssid);
            self.state = WifiState::Connected;
            return Vec::new();
        }
        self.selected_ssid = Some(network.ssid.clone());
        self.selected_security = network.security;
        self.notice = None;
        self.fail_reason = None;
        if network.security.is_open() {
            let credentials = WifiCredentials {
                ssid: network.ssid,
                password: String::new(),
                security: network.security,
            };
            self.pending = Some(credentials.clone());
            // 切换网络：开始连新网络即视为离开旧连接，
            // 失败后不能还显示「已连接旧网络」。
            self.connected_ssid = None;
            self.state = WifiState::Connecting;
            self.radio_on = true;
            alloc::vec![WifiAction::Connect(credentials)]
        } else {
            let prefill = match &self.saved {
                Some(saved) if saved.ssid == network.ssid => saved.password.as_str(),
                _ => "",
            };
            self.keyboard = Some(TextInput::password(prefill));
            self.state = WifiState::EnteringPassword;
            // 输密码期间射频保持关：打字要几十秒，陪开纯耗电。
            self.radio_on = false;
            Vec::new()
        }
    }

    /// 输密码时喂键盘按键。确认键先做格式校验：不合格留在
    /// 键盘屏显示错误、缓冲保留；合格才进连接中并开射频。
    /// 取消键回列表。其它状态下喂键忽略。
    pub fn press_key(&mut self, key: TextKey) -> Vec<WifiAction> {
        if self.state != WifiState::EnteringPassword {
            return Vec::new();
        }
        if key == TextKey::Confirm {
            let Some(keyboard) = &self.keyboard else {
                return Vec::new();
            };
            if let Err(error) = validate_password(self.selected_security, keyboard.text()) {
                self.notice = Some(error.message());
                return Vec::new();
            }
        }
        let Some(keyboard) = &mut self.keyboard else {
            return Vec::new();
        };
        match keyboard.press(key) {
            TextInputOutcome::Confirmed(password) => {
                let credentials = WifiCredentials {
                    ssid: self.selected_ssid.clone().unwrap_or_default(),
                    password,
                    security: self.selected_security,
                };
                self.keyboard = None;
                self.pending = Some(credentials.clone());
                // 同上：切换网络时旧连接作废。
                self.connected_ssid = None;
                self.state = WifiState::Connecting;
                self.notice = None;
                self.radio_on = true;
                alloc::vec![WifiAction::Connect(credentials)]
            }
            TextInputOutcome::Cancelled => {
                self.keyboard = None;
                self.selected_ssid = None;
                self.notice = None;
                self.state = WifiState::Idle;
                Vec::new()
            }
            TextInputOutcome::Editing => {
                // 开始改密码就清掉旧错误提示，避免对着已改的
                // 输入还显示「太短」。
                self.notice = None;
                Vec::new()
            }
            TextInputOutcome::Ignored | TextInputOutcome::Invalid(_) => Vec::new(),
        }
    }

    /// 固件回报连接结果。成功：转已连接、射频保持开、产出
    /// 存凭据动作。失败：关射频，凭据保留供重试/改密码。
    pub fn on_connect_result(&mut self, result: Result<(), WifiFailReason>) -> Vec<WifiAction> {
        if self.state != WifiState::Connecting {
            return Vec::new();
        }
        match result {
            Ok(()) => {
                let credentials = self.pending.take();
                self.connected_ssid = credentials.as_ref().map(|c| c.ssid.clone());
                self.state = WifiState::Connected;
                self.fail_reason = None;
                self.radio_on = true;
                match credentials {
                    Some(credentials) => {
                        self.saved = Some(credentials.clone());
                        alloc::vec![WifiAction::SaveCredentials(credentials)]
                    }
                    None => Vec::new(),
                }
            }
            Err(reason) => {
                self.state = WifiState::Failed;
                self.fail_reason = Some(reason);
                self.radio_on = false;
                alloc::vec![WifiAction::RadioOff]
            }
        }
    }

    /// 失败后原样重试（密码没输错、只是信号抖动时最省事）。
    pub fn retry_connect(&mut self) -> Vec<WifiAction> {
        if self.state != WifiState::Failed {
            return Vec::new();
        }
        let Some(credentials) = self.pending.clone() else {
            return Vec::new();
        };
        self.state = WifiState::Connecting;
        self.fail_reason = None;
        self.radio_on = true;
        alloc::vec![WifiAction::Connect(credentials)]
    }

    /// 失败后改密码：回键盘屏并预填刚才输的密码（掩码显示），
    /// 用户只需改错的那几位，不用整串重打。
    pub fn edit_password(&mut self) -> Vec<WifiAction> {
        if self.state != WifiState::Failed {
            return Vec::new();
        }
        let prefill = self
            .pending
            .as_ref()
            .map(|c| c.password.as_str())
            .unwrap_or("");
        self.keyboard = Some(TextInput::password(prefill));
        self.state = WifiState::EnteringPassword;
        self.fail_reason = None;
        self.notice = None;
        self.radio_on = false;
        Vec::new()
    }

    /// 取消进行中的连接（连接中点取消）：断开并关射频回列表。
    pub fn cancel_connect(&mut self) -> Vec<WifiAction> {
        if self.state != WifiState::Connecting {
            return Vec::new();
        }
        self.state = WifiState::Idle;
        self.pending = None;
        self.selected_ssid = None;
        self.radio_on = false;
        alloc::vec![WifiAction::Disconnect, WifiAction::RadioOff]
    }

    /// 从输密码/失败/已连接状态回列表。已连接时回列表不断开
    /// （连接保持，列表里标「已连接」）；要断开走
    /// [`Self::disconnect`]。
    pub fn back_to_list(&mut self) -> Vec<WifiAction> {
        match self.state {
            WifiState::EnteringPassword => {
                self.keyboard = None;
                self.selected_ssid = None;
                self.notice = None;
                self.state = WifiState::Idle;
                Vec::new()
            }
            WifiState::Failed => {
                self.pending = None;
                self.selected_ssid = None;
                self.fail_reason = None;
                self.state = WifiState::Idle;
                Vec::new()
            }
            WifiState::Connected => {
                self.state = WifiState::Idle;
                // radio_on 保持 true：还连着网络，关射频等于断开。
                Vec::new()
            }
            WifiState::Idle | WifiState::Scanning | WifiState::Connecting => Vec::new(),
        }
    }

    /// 主动断开已连接网络并关射频。
    pub fn disconnect(&mut self) -> Vec<WifiAction> {
        if self.connected_ssid.is_none() {
            return Vec::new();
        }
        self.connected_ssid = None;
        self.selected_ssid = None;
        self.state = WifiState::Idle;
        self.radio_on = false;
        alloc::vec![WifiAction::Disconnect, WifiAction::RadioOff]
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::TextKey;
    use alloc::vec;

    fn network(ssid: &str, rssi: i16, security: WifiSecurity) -> WifiNetwork {
        WifiNetwork {
            ssid: String::from(ssid),
            rssi_dbm: rssi,
            security,
            channel: 6,
        }
    }

    fn flow_with_results() -> WifiFlow {
        let mut flow = WifiFlow::new(30, None);
        flow.start_scan();
        flow.on_scan_results(vec![
            network("HomeWiFi", -45, WifiSecurity::Wpa2),
            network("CafeOpen", -70, WifiSecurity::Open),
            network("Neighbor", -82, WifiSecurity::Wpa3),
        ]);
        flow
    }

    fn type_password(flow: &mut WifiFlow, password: &str) {
        for c in password.chars() {
            flow.press_key(TextKey::Char(c));
        }
    }

    #[test]
    fn no_auto_scan_radio_off_until_manual_scan() {
        let mut flow = WifiFlow::new(30, None);
        assert_eq!(flow.state(), WifiState::Idle);
        assert!(!flow.radio_on(), "构造后射频必须关着，不自动扫描");
        assert!(flow.networks().is_empty());
        // tick 不会自己触发扫描。
        assert!(flow.tick(60_000).is_empty());
        assert_eq!(flow.state(), WifiState::Idle);
        let actions = flow.start_scan();
        assert_eq!(actions, vec![WifiAction::StartScan { timeout_ms: 30_000 }]);
        assert_eq!(flow.state(), WifiState::Scanning);
        assert!(flow.radio_on());
        // 扫描中再点扫描忽略（单次扫描，不叠加）。
        assert!(flow.start_scan().is_empty());
    }

    #[test]
    fn scan_timeout_uses_settings_value_and_stops_radio() {
        let mut flow = WifiFlow::new(15, None);
        assert_eq!(flow.scan_timeout_secs(), 15);
        flow.start_scan();
        assert!(flow.tick(14_999).is_empty());
        assert_eq!(flow.state(), WifiState::Scanning);
        let actions = flow.tick(1);
        assert_eq!(actions, vec![WifiAction::StopScan, WifiAction::RadioOff]);
        assert_eq!(flow.state(), WifiState::Idle);
        assert!(!flow.radio_on());
        assert!(flow.notice().unwrap().contains("扫描超时"));
        // 改设置后新上限生效；0 回退默认 30。
        flow.set_scan_timeout_secs(0);
        assert_eq!(flow.scan_timeout_secs(), 30);
        flow.set_scan_timeout_secs(999);
        assert_eq!(flow.scan_timeout_secs(), 120);
    }

    #[test]
    fn cancel_scan_keeps_previous_results_and_ignores_late_results() {
        let mut flow = flow_with_results();
        assert_eq!(flow.networks().len(), 3);
        flow.start_scan();
        let actions = flow.cancel_scan();
        assert_eq!(actions, vec![WifiAction::StopScan, WifiAction::RadioOff]);
        assert!(!flow.radio_on());
        assert_eq!(flow.networks().len(), 3, "取消保留上次列表");
        // 取消后迟到的结果忽略，列表不跳变。
        let actions = flow.on_scan_results(vec![network("Late", -30, WifiSecurity::Wpa2)]);
        assert!(actions.is_empty());
        assert_eq!(flow.networks().len(), 3);
        assert_eq!(flow.networks()[0].ssid, "HomeWiFi");
    }

    #[test]
    fn scan_results_deduped_sorted_filtered_and_radio_off() {
        let mut flow = WifiFlow::new(30, None);
        flow.start_scan();
        let actions = flow.on_scan_results(vec![
            network("Weak", -85, WifiSecurity::Wpa2),
            network("HomeWiFi", -70, WifiSecurity::Wpa2),
            network("", -40, WifiSecurity::Wpa2), // 隐藏网络过滤
            network("HomeWiFi", -45, WifiSecurity::Wpa2), // 同名留强信号
            network("Mid", -60, WifiSecurity::Open),
        ]);
        assert_eq!(actions, vec![WifiAction::RadioOff], "扫完停射频");
        assert!(!flow.radio_on());
        let ssids: Vec<&str> = flow.networks().iter().map(|n| n.ssid.as_str()).collect();
        assert_eq!(ssids, vec!["HomeWiFi", "Mid", "Weak"]);
        assert_eq!(flow.networks()[0].rssi_dbm, -45);
        // 空结果给提示而不是空白屏。
        flow.start_scan();
        flow.on_scan_results(vec![]);
        assert!(flow.networks().is_empty());
        assert!(flow.notice().unwrap().contains("未找到2.4GHz网络"));
    }

    #[test]
    fn scan_error_shows_real_reason_and_keeps_list() {
        let mut flow = flow_with_results();
        flow.start_scan();
        let actions = flow.on_scan_error(String::from("扫描启动失败（错误12345），请重试"));
        assert_eq!(actions, vec![WifiAction::RadioOff]);
        assert_eq!(flow.state(), WifiState::Idle);
        assert!(!flow.radio_on());
        assert_eq!(flow.networks().len(), 3, "失败保留上次列表");
        assert!(flow.notice().unwrap().contains("扫描启动失败"));
        // 非扫描状态迟到的错误忽略。
        assert!(flow.on_scan_error(String::from("x")).is_empty());
    }

    #[test]
    fn select_open_network_connects_directly() {
        let mut flow = flow_with_results();
        let index = flow
            .networks()
            .iter()
            .position(|n| n.ssid == "CafeOpen")
            .unwrap();
        let actions = flow.select_network(index);
        assert_eq!(flow.state(), WifiState::Connecting);
        assert!(flow.radio_on());
        assert!(matches!(
            &actions[..],
            [WifiAction::Connect(c)] if c.ssid == "CafeOpen" && c.password.is_empty()
        ));
        let actions = flow.on_connect_result(Ok(()));
        assert_eq!(flow.state(), WifiState::Connected);
        assert_eq!(flow.connected_ssid(), Some("CafeOpen"));
        assert!(matches!(
            &actions[..],
            [WifiAction::SaveCredentials(c)] if c.ssid == "CafeOpen"
        ));
    }

    #[test]
    fn select_secured_network_password_flow_to_connected() {
        let mut flow = flow_with_results();
        let actions = flow.select_network(0);
        assert!(actions.is_empty());
        assert_eq!(flow.state(), WifiState::EnteringPassword);
        assert!(!flow.radio_on(), "输密码期间射频关着省电");
        assert_eq!(flow.selected_ssid(), Some("HomeWiFi"));
        type_password(&mut flow, "correct horse");
        let actions = flow.press_key(TextKey::Confirm);
        assert_eq!(flow.state(), WifiState::Connecting);
        assert!(flow.radio_on());
        assert!(matches!(
            &actions[..],
            [WifiAction::Connect(c)] if c.password == "correct horse"
        ));
        flow.on_connect_result(Ok(()));
        assert_eq!(flow.state(), WifiState::Connected);
        assert!(flow.is_saved("HomeWiFi"));
        assert!(flow.is_connected("HomeWiFi"));
    }

    #[test]
    fn short_password_rejected_before_connecting_buffer_kept() {
        let mut flow = flow_with_results();
        flow.select_network(0);
        type_password(&mut flow, "short");
        let actions = flow.press_key(TextKey::Confirm);
        assert!(actions.is_empty());
        assert_eq!(flow.state(), WifiState::EnteringPassword);
        assert!(!flow.radio_on(), "格式不合格不开射频白连一次");
        assert!(flow.notice().unwrap().contains("至少 8 位"));
        assert_eq!(flow.keyboard().unwrap().text(), "short");
        // 补够位数后确认通过，错误提示清除。
        type_password(&mut flow, "123");
        assert!(flow.notice().is_none());
        flow.press_key(TextKey::Confirm);
        assert_eq!(flow.state(), WifiState::Connecting);
    }

    #[test]
    fn saved_password_prefilled_and_cancel_returns_to_list() {
        let saved = WifiCredentials {
            ssid: String::from("HomeWiFi"),
            password: String::from("saved-password"),
            security: WifiSecurity::Wpa2,
        };
        let mut flow = WifiFlow::new(30, Some(saved));
        flow.start_scan();
        flow.on_scan_results(vec![network("HomeWiFi", -45, WifiSecurity::Wpa2)]);
        assert!(flow.is_saved("HomeWiFi"));
        flow.select_network(0);
        let keyboard = flow.keyboard().unwrap();
        assert_eq!(keyboard.text(), "saved-password");
        // 预填也走掩码，不回显明文。
        assert_eq!(keyboard.display_text(), "•".repeat(14));
        flow.press_key(TextKey::Cancel);
        assert_eq!(flow.state(), WifiState::Idle);
        assert!(flow.keyboard().is_none());
    }

    #[test]
    fn connect_failure_retry_and_edit_password() {
        let mut flow = flow_with_results();
        flow.select_network(0);
        type_password(&mut flow, "wrong-password");
        flow.press_key(TextKey::Confirm);
        let actions = flow.on_connect_result(Err(WifiFailReason::WrongPassword));
        assert_eq!(actions, vec![WifiAction::RadioOff]);
        assert_eq!(flow.state(), WifiState::Failed);
        assert!(!flow.radio_on());
        assert_eq!(
            flow.fail_reason().unwrap().message(),
            "密码错误，请检查后重试"
        );
        // 原样重试：同一凭据再连一次。
        let actions = flow.retry_connect();
        assert!(matches!(
            &actions[..],
            [WifiAction::Connect(c)] if c.password == "wrong-password"
        ));
        flow.on_connect_result(Err(WifiFailReason::WrongPassword));
        // 改密码：预填刚才输的，只改错位。
        flow.edit_password();
        assert_eq!(flow.state(), WifiState::EnteringPassword);
        assert_eq!(flow.keyboard().unwrap().text(), "wrong-password");
        flow.press_key(TextKey::Backspace);
        type_password(&mut flow, "X");
        flow.press_key(TextKey::Confirm);
        assert_eq!(flow.state(), WifiState::Connecting);
    }

    #[test]
    fn back_to_list_disconnect_and_scan_guard_while_connected() {
        let mut flow = flow_with_results();
        flow.select_network(1); // CafeOpen 开放网络
        flow.on_connect_result(Ok(()));
        // 已连接时不许扫描（先断开），回列表保持连接。
        flow.back_to_list();
        assert_eq!(flow.state(), WifiState::Idle);
        assert!(flow.radio_on(), "回列表不断开，射频保持");
        assert!(flow.start_scan().is_empty());
        let actions = flow.disconnect();
        assert_eq!(actions, vec![WifiAction::Disconnect, WifiAction::RadioOff]);
        assert!(!flow.radio_on());
        assert!(flow.connected_ssid().is_none());
        // 断开后可以扫描。
        assert!(!flow.start_scan().is_empty());
    }

    #[test]
    fn switching_network_clears_old_connection_on_failure() {
        let mut flow = flow_with_results();
        flow.select_network(1); // CafeOpen
        flow.on_connect_result(Ok(()));
        flow.back_to_list();
        // 点已连接网络回状态屏，不重复连接。
        assert!(flow.select_network(1).is_empty());
        assert_eq!(flow.state(), WifiState::Connected);
        flow.back_to_list();
        // 改连加密网络并失败：旧连接已作废，不假装还连着。
        flow.select_network(0);
        type_password(&mut flow, "wrong-password");
        flow.press_key(TextKey::Confirm);
        assert!(flow.connected_ssid().is_none());
        flow.on_connect_result(Err(WifiFailReason::WrongPassword));
        assert_eq!(flow.state(), WifiState::Failed);
        assert!(flow.connected_ssid().is_none());
        assert!(!flow.radio_on());
    }

    #[test]
    fn cancel_connect_and_invalid_transitions_ignored() {
        let mut flow = flow_with_results();
        // Idle 下的各种误发事件忽略不 panic。
        assert!(flow.cancel_scan().is_empty());
        assert!(flow.retry_connect().is_empty());
        assert!(flow.edit_password().is_empty());
        assert!(flow.on_connect_result(Ok(())).is_empty());
        assert!(flow.select_network(99).is_empty());
        assert!(flow.press_key(TextKey::Char('a')).is_empty());
        flow.select_network(1);
        assert_eq!(flow.state(), WifiState::Connecting);
        // 连接中不能选别的网络/扫描。
        assert!(flow.select_network(0).is_empty());
        assert!(flow.start_scan().is_empty());
        let actions = flow.cancel_connect();
        assert_eq!(actions, vec![WifiAction::Disconnect, WifiAction::RadioOff]);
        assert_eq!(flow.state(), WifiState::Idle);
        assert!(!flow.radio_on());
        // 取消后迟到的连接结果忽略。
        assert!(flow.on_connect_result(Ok(())).is_empty());
        assert_eq!(flow.state(), WifiState::Idle);
    }

    #[test]
    fn scroll_clamps_and_row_hit_testing() {
        let mut flow = WifiFlow::new(30, None);
        flow.start_scan();
        let many: Vec<WifiNetwork> = (0..12)
            .map(|i| {
                network(
                    &alloc::format!("Net{i}"),
                    -40 - i as i16,
                    WifiSecurity::Wpa2,
                )
            })
            .collect();
        flow.on_scan_results(many);
        assert_eq!(flow.networks().len(), 12);
        flow.scroll_by(100);
        assert_eq!(flow.scroll_offset(), 12 - WIFI_VISIBLE_ROWS);
        flow.scroll_by(-100);
        assert_eq!(flow.scroll_offset(), 0);
        flow.scroll_by(3);
        // 第一可见行命中第 3 条；列表下方按钮区不命中行。
        let row = wifi_row_rect(0);
        assert_eq!(
            wifi_row_at(160, row.y + 10, flow.scroll_offset(), 12),
            Some(3)
        );
        assert_eq!(wifi_row_at(160, 430, flow.scroll_offset(), 12), None);
        assert_eq!(wifi_row_at(160, 10, flow.scroll_offset(), 12), None);
    }

    #[test]
    fn credentials_encode_decode_round_trip_and_corruption() {
        let credentials = WifiCredentials {
            ssid: String::from("家里WiFi"),
            password: String::from("p@ss w0rd!"),
            security: WifiSecurity::Wpa2Wpa3,
        };
        let bytes = credentials.encode().unwrap();
        assert_eq!(WifiCredentials::decode(&bytes), Some(credentials));
        // 损坏数据一律 None：截断、坏版本、坏长度、坏 UTF-8。
        assert_eq!(WifiCredentials::decode(&bytes[..bytes.len() - 1]), None);
        let mut bad = bytes.clone();
        bad[0] = 99;
        assert_eq!(WifiCredentials::decode(&bad), None);
        let mut bad = bytes.clone();
        bad[2] = 200;
        assert_eq!(WifiCredentials::decode(&bad), None);
        assert_eq!(WifiCredentials::decode(&[1, 2, 1, 0xFF, 0]), None);
        assert_eq!(WifiCredentials::decode(&[]), None);
        // 超长不截断：编码直接拒绝。
        let too_long = WifiCredentials {
            ssid: "x".repeat(33),
            password: String::new(),
            security: WifiSecurity::Wpa2,
        };
        assert_eq!(too_long.encode(), None);
    }

    #[test]
    fn password_validation_per_security() {
        assert!(validate_password(WifiSecurity::Open, "").is_ok());
        assert_eq!(
            validate_password(WifiSecurity::Wpa2, ""),
            Err(PasswordError::Empty)
        );
        assert_eq!(
            validate_password(WifiSecurity::Wpa3, "1234567"),
            Err(PasswordError::TooShort { min: 8 })
        );
        assert!(validate_password(WifiSecurity::Wpa2, "12345678").is_ok());
        assert!(validate_password(WifiSecurity::Wep, "abcde").is_ok());
        assert!(validate_password(WifiSecurity::Wep, "0123456789").is_ok());
        assert_eq!(
            validate_password(WifiSecurity::Wep, "abcdef"),
            Err(PasswordError::WepFormat)
        );
    }

    #[test]
    fn server_address_validation_and_keyboard_reuse() {
        assert_eq!(
            validate_server_address("  http://192.168.1.10:18921 "),
            Ok(String::from("http://192.168.1.10:18921"))
        );
        assert_eq!(
            validate_server_address("   "),
            Err(ServerAddressError::Empty)
        );
        assert_eq!(
            validate_server_address("192.168. 1.10"),
            Err(ServerAddressError::ContainsSpace)
        );
        // 同一键盘、明文显示、预填当前地址。
        let keyboard = server_address_keyboard(Some("http://192.168.1.10:18921"));
        assert!(!keyboard.masked());
        assert_eq!(keyboard.display_text(), "http://192.168.1.10:18921");
        let keyboard = server_address_keyboard(None);
        assert!(keyboard.is_empty());
    }

    #[test]
    fn signal_bars_thresholds() {
        let bars = |rssi| network("x", rssi, WifiSecurity::Wpa2).signal_bars();
        assert_eq!(bars(-40), 4);
        assert_eq!(bars(-50), 4);
        assert_eq!(bars(-51), 3);
        assert_eq!(bars(-65), 2);
        assert_eq!(bars(-75), 1);
        assert_eq!(bars(-90), 0);
    }

    #[test]
    fn wifi_geometry_meets_size_minimums() {
        assert!(wifi_scan_button_rect().h >= 40);
        assert!(wifi_back_button_rect().h >= 40);
        assert!(wifi_server_button_rect().h >= 40);
        for visible in 0..WIFI_VISIBLE_ROWS {
            let row = wifi_row_rect(visible);
            assert_eq!(row.h, WIFI_ROW_HEIGHT_PX);
            assert!(row.h >= 48);
            assert!(row.bottom() <= wifi_back_button_rect().y);
        }
        assert_eq!(wifi_row_rect(0).y, 100);
        assert_eq!(wifi_row_rect(WIFI_VISIBLE_ROWS - 1).bottom(), 418);
        for index in 0..3 {
            let button = wifi_status_button_rect(index);
            assert!(button.h >= 40);
            assert!(button.bottom() <= 480);
        }
        // 扫描按钮与列表不重叠。
        assert!(wifi_scan_button_rect().bottom() <= wifi_row_rect(0).y);
    }
}
