//! UI 布局与触摸分区常量（Maicy 2026-12-24 定，骨架阶段只定常量
//! 与分区判定，不实现完整 UI）。
//!
//! ## UI 路线
//!
//! - **精简路线，embedded-graphics 自绘，不用 LVGL**。页面就三类：
//!   阅读页、目录/书架列表页、数字输入（跳章）。不做通用控件库，
//!   每个页面直接往帧缓冲画（display::FrameBuffer 实现
//!   embedded-graphics DrawTarget）。
//! - 纯逻辑（分页、目录、数字输入法状态机、文本处理）在
//!   reader-core，固件与桌面模拟器共用同一套绘制层代码路径，
//!   本模块只放固件侧的几何常量与触摸分区。
//!
//! ## 触摸目标尺寸（硬要求）
//!
//! Maicy 原话：「别指望我的手指变成 fps 训练器」。
//! - 所有可点区域高度 **至少 48px**（MIN_TOUCH_TARGET_H）；
//! - 列表行高 **56px 起**（LIST_ROW_H）；
//! - 按钮之间留足间距（BUTTON_GAP），相邻热区不贴边，
//!   宁可一屏少放两行，不做小按钮。
//!
//! 新增任何可点元素先对照这三条，不达标不许进 UI。
//!
//! ## 中文文本（特别小心，细则在 reader-core 实现，这里定口径）
//!
//! - 字体子集必须覆盖常用汉字 + 中文标点，子集生成时按语料
//!   频次表核对覆盖率，不要只按 GB2312 一级字想当然；
//! - TXT 编码：UTF-8 与 GBK 都要支持，打开时探测/转码，
//!   转码失败的字节不能让整章崩掉；
//! - 标点避头尾：句号/逗号/右括号等不能出现在行首，
//!   左括号/左引号不能出现在行尾（见下方常量表）；
//! - 全角/半角混排：全角字符占一个汉字宽，半角字母数字按
//!   半宽排，排版宽度计算不能一律按 char 数乘字宽；
//! - 缺字回退：子集没有的字画 □（MISSING_GLYPH）或跳过，
//!   并计数上报（日志/统计），不许静默吞字也不许 panic。

use crate::board;

// ---- 触摸目标尺寸（硬下限）----
/// 所有可点区域的最小高度。
pub const MIN_TOUCH_TARGET_H: u16 = 48;
/// 列表行高下限（目录/书架）。一屏 480px 扣掉状态栏与底栏后
/// 约 6 行，接受这个密度，不许压行高塞更多。
pub const LIST_ROW_H: u16 = 56;
/// 按钮最小高度（比通用下限再大一档）。
pub const BUTTON_H: u16 = 56;
/// 相邻按钮/热区之间的最小间距。
pub const BUTTON_GAP: u16 = 12;
/// 页面左右边距。
pub const PAGE_MARGIN: u16 = 16;
/// 状态栏高度（不可点也按这个留，防误触阅读热区）。
pub const STATUS_BAR_H: u16 = 48;
/// 底部导航栏高度。
pub const BOTTOM_BAR_H: u16 = 64;

// ---- 阅读页翻页热区：左右各占屏宽 1/3 ----
/// 左热区宽度（上一页）：320/3 = 106。
pub const PAGE_PREV_ZONE_W: u16 = board::LCD_WIDTH / 3;
/// 右热区起始 x（下一页）：320 - 106 = 214。
pub const PAGE_NEXT_ZONE_X: u16 = board::LCD_WIDTH - board::LCD_WIDTH / 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapZone {
    PrevPage,
    /// 中间 1/3：呼出菜单（目录/亮度/跳章入口）。
    Menu,
    NextPage,
}

/// 阅读页点按分区：左 1/3 上一页、右 1/3 下一页、中间菜单。
/// 全高生效（状态栏区域由页面层先拦截，不进这里）。
pub fn classify_reading_tap(x: u16) -> TapZone {
    if x < PAGE_PREV_ZONE_W {
        TapZone::PrevPage
    } else if x >= PAGE_NEXT_ZONE_X {
        TapZone::NextPage
    } else {
        TapZone::Menu
    }
}

// ---- 目录页数字输入法（only number：跳章/跳页）----
//
// 只要数字：数字键盘 + 退格 + 确认/取消，不做拼音/手写。
// 输入状态机（累积数字、位数上限、退格、确认产出目标章号）
// 是纯逻辑，放 reader-core 与模拟器共用；这里只定键盘几何
// 与按键枚举，绘制层按 KEYPAD_LAYOUT 画、按 keypad_key_at 判定。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeypadKey {
    Digit(u8),
    Backspace,
    Confirm,
    Cancel,
}

/// 键盘布局：3 列 × 4 行，末行退格/0/确认；取消是键盘上方
/// 独立的整宽按钮（高度 BUTTON_H），不挤进键盘格子。
pub const KEYPAD_LAYOUT: [[KeypadKey; 3]; 4] = [
    [
        KeypadKey::Digit(1),
        KeypadKey::Digit(2),
        KeypadKey::Digit(3),
    ],
    [
        KeypadKey::Digit(4),
        KeypadKey::Digit(5),
        KeypadKey::Digit(6),
    ],
    [
        KeypadKey::Digit(7),
        KeypadKey::Digit(8),
        KeypadKey::Digit(9),
    ],
    [
        KeypadKey::Backspace,
        KeypadKey::Digit(0),
        KeypadKey::Confirm,
    ],
];

pub const KEYPAD_COLS: u16 = 3;
pub const KEYPAD_ROWS: u16 = 4;
/// 键高 64px（> 48 下限，数字键是高频点按，再大一档）。
pub const KEYPAD_KEY_H: u16 = 64;
/// 键宽：(320 - 2×16 边距 - 2×12 间距) / 3 = 88。
pub const KEYPAD_KEY_W: u16 =
    (board::LCD_WIDTH - 2 * PAGE_MARGIN - (KEYPAD_COLS - 1) * BUTTON_GAP) / KEYPAD_COLS;

/// 键盘区域总高（含行间距）。
pub const KEYPAD_TOTAL_H: u16 = KEYPAD_ROWS * KEYPAD_KEY_H + (KEYPAD_ROWS - 1) * BUTTON_GAP;

/// 给定键盘左上角原点，判定点按落在哪个键上；落在间距/区域外
/// 返回 None（间距就是防误触的，不要把间距也算给相邻键）。
pub fn keypad_key_at(origin_x: u16, origin_y: u16, x: u16, y: u16) -> Option<KeypadKey> {
    if x < origin_x || y < origin_y {
        return None;
    }
    let rel_x = x - origin_x;
    let rel_y = y - origin_y;
    let col = rel_x / (KEYPAD_KEY_W + BUTTON_GAP);
    let row = rel_y / (KEYPAD_KEY_H + BUTTON_GAP);
    if col >= KEYPAD_COLS || row >= KEYPAD_ROWS {
        return None;
    }
    // 落在键间间距里不算命中。
    if rel_x % (KEYPAD_KEY_W + BUTTON_GAP) >= KEYPAD_KEY_W
        || rel_y % (KEYPAD_KEY_H + BUTTON_GAP) >= KEYPAD_KEY_H
    {
        return None;
    }
    Some(KEYPAD_LAYOUT[row as usize][col as usize])
}

// ---- 中文排版口径常量（实现在 reader-core）----

/// 缺字回退字形。画 □ 并计数，不静默吞字。
pub const MISSING_GLYPH: char = '□';
/// 不能出现在行首的标点（避头）。
pub const NO_LINE_START_PUNCT: &str = "，。、；：？！·…—）】」』〉》”’％";
/// 不能出现在行尾的标点（避尾）。
pub const NO_LINE_END_PUNCT: &str = "（【「『〈《“‘";
/// 正文行高下限参考：字号确定后按 1.4~1.6 倍字号取，
/// 且单行可点选（划线/查词）时整行热区仍须 ≥ MIN_TOUCH_TARGET_H
/// ——阅读页正文不可点选，第一版不为它放大行高。
pub const BODY_LINE_HEIGHT_MIN: u16 = 28;

// ---- 页面状态机：锁屏 → 主屏 → 电子书（Maicy 定）----
//
// 返回路径必须清晰、每页有明确出口：
//   锁屏 --输对 PIN--> 主屏 --点「电子书」--> 书架
//   书架 --点书--> 阅读 --中间热区--> 菜单（目录/设置/回书架）
//   目录/设置 --返回--> 阅读或书架（从哪来回哪去）
//   电子书内任意页 --回主屏--> 主屏；主屏 --锁屏键/超时--> 锁屏
// 深睡唤醒回锁屏还是回阅读页是设置项（settings::WakeTarget），
// 默认回阅读页；light sleep 唤醒保持当前页不变。
// 状态机纯逻辑在 reader-core，固件只供触摸事件与绘制。

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// 四位数 PIN 锁屏。
    Lock,
    /// 应用方格网格主屏。
    Home,
    Ebook(EbookPage),
    /// 占位 app 页：显示「敬请期待」，点任意处/返回键回主屏。
    Placeholder,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EbookPage {
    Shelf,
    Reading,
    /// 目录（含数字键盘跳章）。
    Toc,
    /// 设置（PIN 设置、唤醒目标、亮度等）。
    Settings,
    /// Wi-Fi 列表/输密码/连接状态（子屏由 reader-core
    /// WifiFlow 状态决定，几何在 reader-core wifi/keyboard）。
    Wifi,
}

// ---- 锁屏 PIN ----

/// PIN 位数：四位。
pub const PIN_LEN: usize = 4;
/// 输错反馈：圆点抖动 + 清空已输入。抖动幅度/时长由绘制层定，
/// 不许用小字报错代替——反馈必须一眼可见。
/// 只校验 hash、不存明文、不做真加密（见 settings 模块口径）。
pub const PIN_SHAKE_AMPLITUDE_PX: u16 = 8;

// ---- 锁屏冷却（模仿 iPhone，判定在 reader-core 注入时钟）----
//
// 输错 3 次起锁，阶梯 1min → 5min → 10min 封顶；
// 冷却期键盘禁用 + 倒计时显示。错误计数与冷却状态存 NVS
// （settings::PinLockState），重启不能绕过；无可靠 RTC 时
// 用累计通电时间计时，边界见 settings 模块头。

/// 输错达到这个次数开始冷却。
pub const PIN_COOLDOWN_START_FAILS: u16 = 3;
/// 冷却阶梯（秒）：第 3 次错 60s、第 4 次 300s、第 5 次起 600s 封顶。
pub const PIN_COOLDOWN_STEPS_SECS: [u64; 3] = [60, 300, 600];

/// 按累计错误次数查冷却时长。reader-core 有同一口径的权威实现，
/// 这里仅供固件侧日志/倒计时初值参考，两处改动必须同步。
pub fn pin_cooldown_secs(fail_count: u16) -> u64 {
    if fail_count < PIN_COOLDOWN_START_FAILS {
        0
    } else {
        let idx = (fail_count - PIN_COOLDOWN_START_FAILS) as usize;
        PIN_COOLDOWN_STEPS_SECS[idx.min(PIN_COOLDOWN_STEPS_SECS.len() - 1)]
    }
}

// ---- 主屏应用网格 ----

/// 应用方格每格至少 120×120 量级（大方块，延续触摸尺寸硬要求）。
pub const APP_TILE_MIN: u16 = 120;
pub const APP_GRID_COLS: u16 = 2;
pub const APP_GRID_ROWS: u16 = 2;
/// 格宽：(320 - 2×16 边距 - 12 间距) / 2 = 138。
pub const APP_TILE_W: u16 = (board::LCD_WIDTH - 2 * PAGE_MARGIN - BUTTON_GAP) / APP_GRID_COLS;
pub const APP_TILE_H: u16 = APP_TILE_W;

/// app 注册表条目。架构留注册表：加 app 只加一行 + 一个 Screen，
/// 主屏网格按表绘制，不写死格子位置。
#[derive(Debug, Clone, Copy)]
pub struct AppEntry {
    pub id: &'static str,
    pub title: &'static str,
    /// true = 占位格，点进显示「敬请期待」。
    pub placeholder: bool,
}

/// 主屏四格：第一格「电子书」，其余三个占位（预留 2048 等）。
pub const APPS: [AppEntry; 4] = [
    AppEntry {
        id: "ebook",
        title: "电子书",
        placeholder: false,
    },
    AppEntry {
        id: "2048",
        title: "2048",
        placeholder: true,
    },
    AppEntry {
        id: "reserved-2",
        title: "预留",
        placeholder: true,
    },
    AppEntry {
        id: "reserved-3",
        title: "预留",
        placeholder: true,
    },
];

/// 占位页文案。
pub const PLACEHOLDER_TEXT: &str = "敬请期待";

// ---- 电子书内部风格：精简米白风大控件 ----

/// 米白背景（#FAF6EE 近似 RGB565）。TODO(上板验证): 面板色偏
/// 实测后微调，颜色常量集中在这里，不要散落各页面。
pub const COLOR_BG_MI_WHITE: u16 = 0xFFBD;
/// 正文墨色（近黑）。
pub const COLOR_INK: u16 = 0x2104;
/// 控件边框/分隔线（浅灰棕）。
pub const COLOR_BORDER: u16 = 0xD6BA;
/// 强调色（选中/按钮底，低饱和陶土色，米白风不抢眼）。
pub const COLOR_ACCENT: u16 = 0xC2A6;

// ---- 设置页行（Wi-Fi / 扫描时长 / 同步服务器 / 手动同步）----
//
// 设置页完整列表（PIN/深睡唤醒/亮度/字号…）随完整 UI 一起做，
// 这里先定 Wi-Fi/同步相关四行：行高 LIST_ROW_H 整行可点，
// 几何与命中供 main 使用，绘制走字库真文字（display 模块）。
// 扫描时长档位表与步进纯逻辑在 reader-core settings
// （WIFI_SCAN_TIMEOUT_OPTIONS_SECS，默认 30 秒），这里只定行。

/// 设置行起始 y（状态栏下方留边距）。
pub const SETTINGS_ROW_Y0: u16 = STATUS_BAR_H + 16;
/// 设置行步距（行高 56 + 间距 8，间距满足 ≥6 硬指标）。
pub const SETTINGS_ROW_STRIDE: u16 = LIST_ROW_H + 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsRow {
    /// Wi-Fi 网络：显示未连接/已连接 SSID，点进 Wi-Fi 屏。
    /// 进屏不自动扫描（省电，手动点「扫描」才扫）。
    Wifi,
    /// Wi-Fi 扫描时长：单次扫描上限档位，左半行减小、
    /// 右半行增大（占位交互，完整 UI 做步进按钮后替换）。
    WifiScanTimeout,
    /// 同步服务器：显示当前地址，点进英文键盘输入。
    SyncServer,
    /// 手动同步：点进同步屏（进屏不联网，手动点开始）。
    Sync,
}

/// 设置页 Wi-Fi/同步相关行（顺序即显示顺序）。
pub const SETTINGS_ROWS: [SettingsRow; 4] = [
    SettingsRow::Wifi,
    SettingsRow::WifiScanTimeout,
    SettingsRow::SyncServer,
    SettingsRow::Sync,
];

impl SettingsRow {
    pub fn title(self) -> &'static str {
        match self {
            SettingsRow::Wifi => "Wi-Fi 网络",
            SettingsRow::WifiScanTimeout => "Wi-Fi 扫描时长",
            SettingsRow::SyncServer => "同步服务器",
            SettingsRow::Sync => "手动同步",
        }
    }
}

/// 第 `index` 行区域（整宽留 PAGE_MARGIN 边距）。
pub fn settings_row_rect(index: usize) -> (u16, u16, u16, u16) {
    (
        PAGE_MARGIN,
        SETTINGS_ROW_Y0 + index as u16 * SETTINGS_ROW_STRIDE,
        board::LCD_WIDTH - 2 * PAGE_MARGIN,
        LIST_ROW_H,
    )
}

/// 设置页命中测试：点中哪一行。行间间距不命中（防误触）。
pub fn settings_row_at(x: u16, y: u16) -> Option<SettingsRow> {
    SETTINGS_ROWS.iter().enumerate().find_map(|(index, row)| {
        let (rx, ry, rw, rh) = settings_row_rect(index);
        (x >= rx && x < rx + rw && y >= ry && y < ry + rh).then_some(*row)
    })
}

// ---- Wi-Fi 屏命中（几何在 reader-core，这里做状态分发）----
//
// Wi-Fi 屏子状态由 WifiFlow 决定：Idle/Scanning=列表屏，
// EnteringPassword=键盘屏，Connecting/Connected/Failed=
// 连接状态屏。按钮/行/键盘几何全部来自 reader-core
// （wifi_*_rect / keyboard_area），保证画的和点的是同一套。

use reader_core::keyboard::{
    input_box_rect, keyboard_area, keyboard_key_at, reveal_button_rect, TextInput, TextKey,
};
use reader_core::wifi::{
    wifi_back_button_rect, wifi_row_at, wifi_scan_button_rect, wifi_server_button_rect,
    wifi_status_button_rect, WifiFlow, WifiState,
};

/// Wi-Fi 屏一次点按的语义，main 按此调 WifiService。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WifiTap {
    /// 扫描按钮（Idle=开始扫描，Scanning=取消扫描）。
    ScanButton,
    /// 点选第几条网络（已算滚动偏移）。
    Network(usize),
    /// 列表屏「返回」（回设置页）。
    Back,
    /// 列表屏「服务器地址」。
    ServerAddress,
    /// 连接状态屏第几个纵向按钮（语义随状态，见
    /// `wifi_status_button_count` 注释，main 分发）。
    StatusButton(usize),
    /// 键盘按键（含输入框右侧显示/隐藏按钮）。
    Key(TextKey),
}

/// 连接状态屏按钮数：Connecting 只有「取消连接」；
/// Connected 为「同步服务器/断开连接/返回列表」；
/// Failed 为「重试连接/修改密码/返回列表」（docs/ui.md）。
pub fn wifi_status_button_count(state: WifiState) -> usize {
    match state {
        WifiState::Connecting => 1,
        WifiState::Connected | WifiState::Failed => 3,
        WifiState::Idle | WifiState::Scanning | WifiState::EnteringPassword => 0,
    }
}

/// 键盘屏命中：先查输入框右侧显示/隐藏按钮（密码模式才有），
/// 再查键盘网格。密码键盘与服务器地址键盘共用。
pub fn keyboard_tap_at(keyboard: &TextInput, x: u16, y: u16) -> Option<TextKey> {
    if keyboard.masked() && reveal_button_rect().contains(x, y) {
        return Some(TextKey::ToggleReveal);
    }
    // 输入框本体不可点（纯显示），点中不算按键。
    if input_box_rect().contains(x, y) {
        return None;
    }
    let keys = keyboard.layout(keyboard_area());
    keyboard_key_at(&keys, x, y)
}

/// Wi-Fi 屏命中测试（按 WifiFlow 当前状态分发）。
pub fn wifi_tap_at(flow: &WifiFlow, x: u16, y: u16) -> Option<WifiTap> {
    match flow.state() {
        WifiState::Idle | WifiState::Scanning => {
            if wifi_scan_button_rect().contains(x, y) {
                Some(WifiTap::ScanButton)
            } else if let Some(index) =
                wifi_row_at(x, y, flow.scroll_offset(), flow.networks().len())
            {
                // 扫描中点列表行不选网络（列表是上次的旧结果，
                // 状态机 select_network 也会拒绝，这里先拦下
                // 避免无反馈点按）。
                (flow.state() == WifiState::Idle).then_some(WifiTap::Network(index))
            } else if wifi_back_button_rect().contains(x, y) {
                Some(WifiTap::Back)
            } else if wifi_server_button_rect().contains(x, y) {
                Some(WifiTap::ServerAddress)
            } else {
                None
            }
        }
        WifiState::EnteringPassword => flow
            .keyboard()
            .and_then(|keyboard| keyboard_tap_at(keyboard, x, y))
            .map(WifiTap::Key),
        WifiState::Connecting | WifiState::Connected | WifiState::Failed => (0
            ..wifi_status_button_count(flow.state()))
            .find(|&index| wifi_status_button_rect(index).contains(x, y))
            .map(WifiTap::StatusButton),
    }
}

// ---- 同步屏命中（几何在 sync-client，这里做语义分发）----
//
// 同步屏：状态大横幅 + 三个纵向大按钮（开始同步/服务器
// 地址/返回；token 硬编码、无输入入口，见 sync 模块）。
// 按钮矩形复用 sync-client 的 sync_button_rect 公式
// （y = 150 + index*64）取前三个，返回键上移到第 3 位，
// 画的和点的是同一套。进屏不联网。

/// 同步屏按钮数：开始同步 / 服务器地址 / 返回。
pub const SYNC_BUTTON_COUNT: usize = 3;

/// 同步屏一次点按的语义，main 按此调 SyncService/WifiService。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncTap {
    /// 开始同步（手动触发，唯一联网入口）。
    Start,
    /// 服务器地址（进英文键盘，明文）。
    ServerAddress,
    /// 返回设置页。
    Back,
}

/// 同步屏命中测试。
pub fn sync_tap_at(x: u16, y: u16) -> Option<SyncTap> {
    (0..SYNC_BUTTON_COUNT)
        .find(|&index| sync_client::sync_button_rect(index).contains(x, y))
        .map(|index| match index {
            0 => SyncTap::Start,
            1 => SyncTap::ServerAddress,
            _ => SyncTap::Back,
        })
}

// ---- 书架 / 搜索结果 / 一键更新屏几何 ----
//
// 三屏共用一套列表几何（画的和点的是同一套）：
//   顶栏（30px）→ 操作按钮行（56px）→ 提示行（24px，不可点）
//   → 列表 4 行（行高 64px ≥ LIST_ROW_H，间距 8）
//   → 翻页按钮行（56px）。
// 书架操作行四键：搜索 / 同步更新 / 设置 / 返回（阅读）；
// 搜索结果操作行一键整宽：返回书架。点结果行 = 一键加入
// 本地书架；点书架行 = 打开（阅读页接入前只提示）。

use reader_core::Rect;

/// 列表每页行数。
pub const LIBRARY_PAGE_ROWS: usize = 4;
/// 列表行高（≥ LIST_ROW_H 下限，书名+作者/章数两行字）。
pub const LIBRARY_ROW_H: u16 = 64;
const LIBRARY_ROW_STRIDE: u16 = LIBRARY_ROW_H + 8;
const LIBRARY_ROWS_Y0: u16 = 118;

/// 操作按钮行第 `index` 个（书架 4 键等宽，间距 8）。
pub fn shelf_action_rect(index: usize) -> Rect {
    Rect::new(4 + index as u16 * 80, 36, 72, BUTTON_H)
}

/// 搜索结果「返回书架」整宽按钮（与操作行同 y）。
pub fn results_back_rect() -> Rect {
    Rect::new(8, 36, board::LCD_WIDTH - 16, BUTTON_H)
}

/// 列表第 `visible` 行区域（整宽留 8px 边距）。
pub fn library_row_rect(visible: usize) -> Rect {
    Rect::new(
        8,
        LIBRARY_ROWS_Y0 + visible as u16 * LIBRARY_ROW_STRIDE,
        board::LCD_WIDTH - 16,
        LIBRARY_ROW_H,
    )
}

/// 翻页按钮：0=上一页，1=下一页（等宽，间距 8）。
pub fn library_page_button_rect(index: usize) -> Rect {
    Rect::new(8 + index as u16 * 156, 412, 148, BUTTON_H)
}

/// 列表命中：点中本页第几行（行间间距不命中）。
pub fn library_row_at(x: u16, y: u16, visible_count: usize) -> Option<usize> {
    (0..visible_count.min(LIBRARY_PAGE_ROWS))
        .find(|&visible| library_row_rect(visible).contains(x, y))
}

/// 书架屏一次点按的语义，main 按此分发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfTap {
    Search,
    SyncUpdate,
    Settings,
    Back,
    /// 点中本页第几行（main 换算成书架下标）。
    Row(usize),
    PrevPage,
    NextPage,
}

pub fn shelf_tap_at(x: u16, y: u16, visible_count: usize) -> Option<ShelfTap> {
    for (index, tap) in [
        ShelfTap::Search,
        ShelfTap::SyncUpdate,
        ShelfTap::Settings,
        ShelfTap::Back,
    ]
    .into_iter()
    .enumerate()
    {
        if shelf_action_rect(index).contains(x, y) {
            return Some(tap);
        }
    }
    if library_page_button_rect(0).contains(x, y) {
        return Some(ShelfTap::PrevPage);
    }
    if library_page_button_rect(1).contains(x, y) {
        return Some(ShelfTap::NextPage);
    }
    library_row_at(x, y, visible_count).map(ShelfTap::Row)
}

/// 搜索结果屏一次点按的语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultsTap {
    Back,
    /// 点中本页第几行 = 一键加入本地书架。
    Row(usize),
    PrevPage,
    NextPage,
}

pub fn results_tap_at(x: u16, y: u16, visible_count: usize) -> Option<ResultsTap> {
    if results_back_rect().contains(x, y) {
        return Some(ResultsTap::Back);
    }
    if library_page_button_rect(0).contains(x, y) {
        return Some(ResultsTap::PrevPage);
    }
    if library_page_button_rect(1).contains(x, y) {
        return Some(ResultsTap::NextPage);
    }
    library_row_at(x, y, visible_count).map(ResultsTap::Row)
}

// ---- 一键更新进度屏几何 ----
//
// 大横幅（状态标题+进度细节）+ 明细行 + 底部两键
// （重试更新 / 返回书架）。更新阻塞执行期间点按不处理，
// 两键在完成/失败后生效；进度靠阻塞循环里回调刷屏。

/// 更新进度大横幅区域。
pub fn update_banner_rect() -> Rect {
    Rect::new(8, 44, board::LCD_WIDTH - 16, 120)
}

/// 更新屏底部按钮：0=重试更新，1=返回书架。
pub fn update_button_rect(index: usize) -> Rect {
    library_page_button_rect(index)
}

/// 更新屏一次点按的语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateTap {
    Retry,
    Back,
}

pub fn update_tap_at(x: u16, y: u16) -> Option<UpdateTap> {
    if update_button_rect(0).contains(x, y) {
        Some(UpdateTap::Retry)
    } else if update_button_rect(1).contains(x, y) {
        Some(UpdateTap::Back)
    } else {
        None
    }
}

// ---- 搜索屏（拼音输入法 + 英文键盘）几何 ----
//
// 顶栏 → 关键词框（左）+「英文上屏」键（右）→ 拼音
// 候选栏（上页/5 候选大键/下页）→ 英文键盘。输入法
// 总高 ≤ 半屏 240px（Maicy 2026-12-25）：候选栏 38px
// (y=240) + 间隙 4px + 键盘 192px (y=282..474) + 贴底
// 边距 6px = 240px；关键词框在上半屏不被遮挡。
// 字母进拼音缓冲点候选上屏；「英文上屏」把缓冲原样
// 上屏（英文/拼音片段关键词）；确认键 = 开始搜索，
// 缓冲未上屏时拼在关键词尾一起搜。

/// 搜索屏候选每页个数（与 PinyinIme page_size 一致）。
pub const SEARCH_CANDIDATE_PAGE_SIZE: u8 = 5;
/// 关键词输入框。
pub fn search_box_rect() -> Rect {
    Rect::new(8, 38, 196, BUTTON_H)
}
/// 「英文上屏」按钮。
pub fn search_english_rect() -> Rect {
    Rect::new(212, 38, 100, BUTTON_H)
}
/// 候选栏区域。
pub fn search_candidate_bar_rect() -> Rect {
    Rect::new(8, 240, board::LCD_WIDTH - 16, 38)
}
/// 候选栏翻页键：0=上页，1=下页。
pub fn search_candidate_page_rect(index: usize) -> Rect {
    if index == 0 {
        Rect::new(8, 240, 40, 38)
    } else {
        Rect::new(272, 240, 40, 38)
    }
}
/// 第 `index` 个候选字大键（40×38）。
pub fn search_candidate_rect(index: usize) -> Rect {
    Rect::new(52 + index as u16 * 44, 240, 40, 38)
}
/// 搜索屏键盘区域（与标准键盘区一致，键高 36px，半屏约束）。
pub fn search_keyboard_area() -> Rect {
    Rect::new(6, 282, 308, 192)
}

/// 搜索屏一次点按的语义（键盘键走 TextKey）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTap {
    EnglishCommit,
    Candidate(usize),
    PrevCandidates,
    NextCandidates,
    Key(reader_core::keyboard::TextKey),
}

pub fn search_tap_at(
    keyboard: &reader_core::keyboard::TextInput,
    candidate_count: usize,
    x: u16,
    y: u16,
) -> Option<SearchTap> {
    if search_english_rect().contains(x, y) {
        return Some(SearchTap::EnglishCommit);
    }
    if search_candidate_page_rect(0).contains(x, y) {
        return Some(SearchTap::PrevCandidates);
    }
    if search_candidate_page_rect(1).contains(x, y) {
        return Some(SearchTap::NextCandidates);
    }
    for index in 0..candidate_count.min(usize::from(SEARCH_CANDIDATE_PAGE_SIZE)) {
        if search_candidate_rect(index).contains(x, y) {
            return Some(SearchTap::Candidate(index));
        }
    }
    let keys = keyboard.layout(search_keyboard_area());
    reader_core::keyboard::keyboard_key_at(&keys, x, y).map(SearchTap::Key)
}
