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
