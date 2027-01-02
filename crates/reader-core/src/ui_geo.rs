//! UI 几何与命中判定（单一来源）：每屏绘制（firmware display）
//! 与点按命中（firmware main 分发）共用本模块同一套 Rect，
//! 杜绝画一套点一套。纯逻辑无硬件依赖，host 单测覆盖命中。
//! 视觉口径：Material You、全圆角、无动画、按钮/可点区 48px
//! （2026-12-31 真机放宽版）。屏 320×480。

/// 屏宽（ST77922 320×480）。
pub const LCD_WIDTH: u16 = 320;
/// 屏高。
pub const LCD_HEIGHT: u16 = 480;

use alloc::string::String;

/// 同步屏纵向大按钮几何（原 sync-client flow，现归 UI 几何
/// 单一来源；sync-client re-export 保持旧 API）。
pub fn sync_button_rect(index: usize) -> crate::Rect {
    crate::Rect::new(12, 140 + index as u16 * 60, 296, 48)
}

// ---- 触摸目标尺寸（硬下限）----
/// 所有可点区域的最小高度。
pub const MIN_TOUCH_TARGET_H: u16 = 48;
/// 列表行高（目录 40px；双行书架行 LIBRARY_ROW_H=44px）。
pub const LIST_ROW_H: u16 = 48;
/// 按钮高度（40px ≈6.1mm）。
pub const BUTTON_H: u16 = 48;
/// 相邻按钮/热区之间的最小间距。
pub const BUTTON_GAP: u16 = 10;
/// 页面左右边距。
pub const PAGE_MARGIN: u16 = 16;
/// 状态栏高度。
pub const STATUS_BAR_H: u16 = 36;
/// 底部导航栏高度。
pub const BOTTOM_BAR_H: u16 = 48;

// ---- 阅读页翻页热区：左右各占屏宽 1/3 ----
/// 左热区宽度（上一页）：320/3 = 106。
pub const PAGE_PREV_ZONE_W: u16 = LCD_WIDTH / 3;
/// 右热区起始 x（下一页）：320 - 106 = 214。
pub const PAGE_NEXT_ZONE_X: u16 = LCD_WIDTH - LCD_WIDTH / 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapZone {
    PrevPage,
    /// 中间 1/3：呼出菜单（目录/亮度/跳章入口）。
    Menu,
    NextPage,
}

/// 阅读页顶栏高度：draw_top_bar 分隔线在 y=29，顶栏区
/// y<30 纯显示不可点（docs/ui.md）。
pub const READING_TOP_BAR_H: u16 = 30;
/// 阅读页页脚区起始 y：页脚分隔线在
/// READING_FOOTER_BASELINE_PX-14=456，y>=456 是页脚区。
pub const READING_FOOTER_Y: u16 = crate::READING_FOOTER_BASELINE_PX - 14;

/// 阅读页点按分区：左 1/3 上一页、右 1/3 下一页、中间
/// 菜单；顶栏/页脚 y 区不参与翻页（docs/ui.md），返回
/// None 忽略本次点按。
pub fn classify_reading_tap(x: u16, _y: u16) -> Option<TapZone> {
    // 热区纵向贯通全屏（审计口径）：顶栏/页脚也参与翻页/菜单。
    if x < PAGE_PREV_ZONE_W {
        Some(TapZone::PrevPage)
    } else if x >= PAGE_NEXT_ZONE_X {
        Some(TapZone::NextPage)
    } else {
        Some(TapZone::Menu)
    }
}

// ---- 目录屏（列表态 + 跳章态）----
//
// 目录只列本地已下载章节（1..=local_latest，阅读本身也是
// 本地口径；远端未下载章不能跳，屏上明示本地/远端章数）。
// 两态共用一屏状态（main 的 DirectoryState）：
//   列表态：操作行（跳章输入/返回阅读/返回书架）+ 提示行
//     + 章节行 7 行（行高 40px，当前章高亮，点行直接跳）
//     + 上一页/下一页。章节标题由 main 按本页行号读本地
//     章节文件首行缓存（不每帧重读文件）。
//   跳章态：输入框 + 提示/错误行 + 标准电话键盘
//     （1 2 3 / 4 5 6 / 7 8 9 / 取消 0 退格，0 居中）
//     + 整宽确认栏。键盘几何与输入状态机全在 reader-core
//     num_input（layout_keypad / NumInput），这里只定键盘
//     区域与列表几何，画的和点的是同一套。
// 为什么分两态：标准电话键盘 4 行（键高 44px）+ 确认栏
// + 输入框塞进 480px 后，章节列表只剩 2 行不到（旧 sim
// 5 列×3 行键盘就是为保 3 行列表做的取舍，Maicy 2026-12-26
// 定数字键盘必须标准电话排布后该取舍作废）；分两态后
// 列表一页 7 行、键盘键 64×44px。

/// 目录一页章节行数。
pub const DIRECTORY_PAGE_ROWS: usize = 5;
/// 目录章节行高（= LIST_ROW_H）。
pub const DIRECTORY_ROW_H: u16 = LIST_ROW_H;
const DIRECTORY_ROWS_Y0: u16 = 108;
const DIRECTORY_ROW_STRIDE: u16 = DIRECTORY_ROW_H + 8;

/// 目录屏两态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryMode {
    /// 章节列表（点行跳章）。
    List,
    /// 数字键盘输章号跳章。
    Jump,
}

/// 目录列表一行的展示数据（main 读本地章节文件首行填充，
/// 标题缺失/文件缺失时 main 给兜底文案，不画空白行）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirectoryRow {
    /// 0 起章节下标。
    pub chapter_index: u32,
    pub title: String,
}

/// 三键行统一几何（目录操作行/设置底三键共用）：左右
/// 边距同为 8px、键宽 96、间距 8——8+96+8+96+8+96+8=320。
/// 旧几何右键贴边（右缘 320）/右距仅 2px，左右不对称。
pub fn three_button_rect(index: usize, y: u16) -> Rect {
    Rect::new(12 + index as u16 * 102, y, 92, BUTTON_H)
}

/// 列表态操作行按钮：0=跳章输入，1=返回阅读，2=返回书架。
pub fn directory_action_rect(index: usize) -> Rect {
    three_button_rect(index, 40)
}

/// 列表态第 `visible` 章节行区域（整宽留 8px 边距）。
pub fn directory_row_rect(visible: usize) -> Rect {
    Rect::new(
        12,
        DIRECTORY_ROWS_Y0 + visible as u16 * DIRECTORY_ROW_STRIDE,
        LCD_WIDTH - 24,
        DIRECTORY_ROW_H,
    )
}

/// 列表态翻页按钮：0=上一页，1=下一页（高 40px）。
pub fn directory_page_button_rect(index: usize) -> Rect {
    Rect::new(12 + index as u16 * 152, 404, 144, MIN_TOUCH_TARGET_H)
}

/// 列表态一次点按的语义，main 按此分发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryListTap {
    /// 进跳章态（数字键盘）。
    JumpInput,
    /// 返回阅读页（不跳章，保留当前章/页）。
    BackToReading,
    /// 返回书架。
    BackToShelf,
    /// 点中本页第几行 = 跳到该章。
    Row(usize),
    PrevPage,
    NextPage,
}

pub fn directory_list_tap_at(x: u16, y: u16, visible_count: usize) -> Option<DirectoryListTap> {
    for (index, tap) in [
        DirectoryListTap::JumpInput,
        DirectoryListTap::BackToReading,
        DirectoryListTap::BackToShelf,
    ]
    .into_iter()
    .enumerate()
    {
        if directory_action_rect(index).contains(x, y) {
            return Some(tap);
        }
    }
    if directory_page_button_rect(0).contains(x, y) {
        return Some(DirectoryListTap::PrevPage);
    }
    if directory_page_button_rect(1).contains(x, y) {
        return Some(DirectoryListTap::NextPage);
    }
    (0..visible_count.min(DIRECTORY_PAGE_ROWS))
        .find(|&visible| directory_row_rect(visible).contains(x, y))
        .map(DirectoryListTap::Row)
}

/// 跳章态输入框（跳到第 [__] 章 · 本地共 N 章）。
pub fn directory_input_rect() -> Rect {
    Rect::new(12, 40, LCD_WIDTH - 24, BUTTON_H)
}

/// 跳章态数字键盘区域：reader-core layout_keypad 在此
/// 区域内排 3×4 标准电话键盘 + 确认栏。区域居中收窄到
/// 204px 宽，键 64×44px（≈9.8×6.7mm）、确认栏 40px、
/// 间距 6px，总高 4×44+40+4×6=240px。
pub fn directory_keypad_area() -> Rect {
    Rect::new(44, 116, 232, 264)
}

/// 跳章态键盘命中（几何与 reader-core 绘制同源，
/// 键间间距不命中）。
pub fn directory_jump_key_at(x: u16, y: u16) -> Option<crate::Key> {
    let layout = crate::layout_keypad(directory_keypad_area(), 6);
    crate::num_input::key_at(&layout, x, y)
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

// ---- 顶层导航：锁屏 → 主屏 → 电子书（Maicy 定）----
//
// 返回路径必须清晰、每页有明确出口：
//   开机 --已设 PIN--> 锁屏 --输对--> 主屏 --点「电子书」--> 书架
//   开机 --默认无 PIN--> 主屏（锁屏整屏跳过）
//   主屏 --点占位格--> 「敬请期待」页 --返回主屏--> 主屏
//   书架 --「阅读」--> 阅读 --中间热区--> 目录 --返回书架--> 书架
//   书架 --「目录」--> 目录（当前打开的书）；书架 --「主屏」--> 主屏
//   设置 --返回书架--> 书架（PIN 设置/更改/关闭是设置子屏）
// 深睡唤醒回阅读页（默认）还是回锁屏是设置项
// （crate::WakeTarget），冷启动不走唤醒目标、按 PIN 有无
// 进锁屏/主屏。状态机纯逻辑在 reader-core nav（Nav/PinGate/
// PinSetup 与 app 注册表 APPS），本模块只定固件侧几何与命中，
// 不再自带第二套 Screen/注册表（骨架阶段的占位定义已删除）。

// ---- 锁屏 / PIN 设置数字键盘 ----
//
// 标准电话键盘排布（Maicy 定）：3 列 × 4 行，
//   1 2 3 / 4 5 6 / 7 8 9 / 清空（或取消） 0 退格
// 每键 64×44px、间距 6px、起始 (58, 236)，键盘区高
// 4×44+3×6=194px，底边 430，底部小字在 462 基线。
// 输满四位自动校验（reader-core PinGate/PinSetup 口径），
// 不设确认键。冷却阶梯 1→5→10 分钟封顶、错误计数与
// 剩余冷却存 NVS 的判定全在 reader-core pin，这里不复制常量。

/// PIN 位数：四位（与 crate::pin::PIN_LEN 一致，绘制圆点用）。
pub const PIN_LEN: usize = crate::pin::PIN_LEN;
/// 输错反馈：圆点抖动幅度。只校验 hash、不存明文、不做真加密
/// （见 settings 模块口径）。
pub const PIN_SHAKE_AMPLITUDE_PX: i32 = 8;

pub const PIN_KEY_W: u16 = 72;
pub const PIN_KEY_H: u16 = 52;
pub const PIN_KEY_GAP: u16 = 8;
pub const PIN_KEYPAD_X: u16 = 44;
pub const PIN_KEYPAD_Y: u16 = 228;
/// PIN 圆点中心 y（键盘上方状态行之上）。
pub const PIN_DOTS_Y: i32 = 176;
pub const PIN_DOT_R: i32 = 7;
pub const PIN_DOT_GAP: i32 = 30;

/// PIN 键盘一个键：语义（reader-core Key）+ 键面 + 区域。
#[derive(Debug, Clone, Copy)]
pub struct PinKey {
    pub key: crate::Key,
    pub label: &'static str,
    pub rect: Rect,
}

/// PIN 键盘 12 键。`middle_label` 区分锁屏「清空」（清掉已输入）
/// 与 PIN 设置「取消」（放弃整个流程）：两者语义同为 Key::Cancel，
/// 区别在 PinGate（清缓冲）与 PinSetup（放弃）的处理，位置同在
/// 末行左格（电话键盘左下空格位）。
pub fn pin_keypad_keys(middle_label: &'static str) -> [PinKey; 12] {
    let cell = |col: u16, row: u16| {
        Rect::new(
            PIN_KEYPAD_X + col * (PIN_KEY_W + PIN_KEY_GAP),
            PIN_KEYPAD_Y + row * (PIN_KEY_H + PIN_KEY_GAP),
            PIN_KEY_W,
            PIN_KEY_H,
        )
    };
    let digit = |col: u16, row: u16, d: u8, label: &'static str| PinKey {
        key: crate::Key::Digit(d),
        label,
        rect: cell(col, row),
    };
    [
        digit(0, 0, 1, "1"),
        digit(1, 0, 2, "2"),
        digit(2, 0, 3, "3"),
        digit(0, 1, 4, "4"),
        digit(1, 1, 5, "5"),
        digit(2, 1, 6, "6"),
        digit(0, 2, 7, "7"),
        digit(1, 2, 8, "8"),
        digit(2, 2, 9, "9"),
        PinKey {
            key: crate::Key::Cancel,
            label: middle_label,
            rect: cell(0, 3),
        },
        digit(1, 3, 0, "0"),
        PinKey {
            key: crate::Key::Backspace,
            label: "退格",
            rect: cell(2, 3),
        },
    ]
}

/// PIN 键盘命中：键间间距不命中（防误触）。
pub fn pin_key_at(middle_label: &'static str, x: u16, y: u16) -> Option<crate::Key> {
    pin_keypad_keys(middle_label)
        .iter()
        .find(|k| k.rect.contains(x, y))
        .map(|k| k.key)
}

// ---- 主屏应用网格 / 占位页 / PIN 管理页 ----
//
// 网格几何与注册表在 reader-core nav（home_grid_area 14,96 起、
// 140×140 格、边距 14、间距 12），绘制与命中共用 layout_app_grid，
// 这里只做一层转发，免得 main/display 各算一遍。

/// 主屏点按命中哪个 app（格间间距返回 None）。
pub fn home_app_at(x: u16, y: u16) -> Option<crate::AppId> {
    let cells = crate::layout_app_grid(
        crate::nav::home_grid_area(),
        crate::nav::DEFAULT_GRID_GAP_PX,
    );
    crate::app_at(&cells, x, y)
}

/// 占位页「返回主屏」按钮（整宽，高 40px）。
pub fn placeholder_back_rect() -> Rect {
    Rect::new(PAGE_MARGIN, 392, LCD_WIDTH - 2 * PAGE_MARGIN, BUTTON_H)
}

/// PIN 管理页按钮：0=更改 PIN，1=关闭 PIN，2=返回设置。
/// 纵向按钮，行高 40px、间距 8px。
pub fn pin_manage_button_rect(index: usize) -> Rect {
    Rect::new(
        PAGE_MARGIN,
        180 + index as u16 * (BUTTON_H + 12),
        LCD_WIDTH - 2 * PAGE_MARGIN,
        BUTTON_H,
    )
}

/// PIN 管理页命中：点中第几个按钮。
pub fn pin_manage_button_at(x: u16, y: u16) -> Option<usize> {
    (0..3).find(|&index| pin_manage_button_rect(index).contains(x, y))
}

/// 占位页文案。
pub const PLACEHOLDER_TEXT: &str = "敬请期待";

// 配色 token 在 crate::theme（浅米白/深色两套），
// 固件各屏统一取色，禁止硬编码颜色。

// ---- 设置页行（PIN / 深睡唤醒 / 阅读字号 / Wi-Fi / 同步）----
//
// 八行列表 + 底部三键（深色模式切换 / 充满重置电量 / 返回书架，各高
// 40px）：返回出口必须是真按钮，不能靠点顶栏小字。
// 顺序：锁屏 PIN、深睡唤醒、阅读字号、防烧屏熄屏、Wi-Fi
// 网络、扫描时长、同步服务器、手动同步。
// 行高 40px（≈6.1mm）：八行 + 底部三键一屏全可见，
// 字号三段按钮同为 40px 高。
// 扫描时长档位表与步进、字号档位与降级判定纯逻辑在
// reader-core settings，这里只定行与分段几何。

/// 设置行起始 y（顶栏 36px 下方）。
pub const SETTINGS_ROW_Y0: u16 = 34;
/// 设置行高（40px）：九行一屏，行高由 44 压到 40。
pub const SETTINGS_ROW_H: u16 = 40;
/// 设置行步距（行高 40 + 间距 3）。九行止于
/// 34 + 8x43 + 40 = 418，底部三键 y=424..464。
pub const SETTINGS_ROW_STRIDE: u16 = SETTINGS_ROW_H + 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsRow {
    /// 锁屏 PIN：未设置点按进设置流程（输两次确认）；
    /// 已设置点按进管理页（更改需验旧 PIN、关闭需验旧 PIN）。
    /// 默认无 PIN，锁屏整屏跳过（docs/ui.md 口径）。
    Pin,
    /// 深睡唤醒目标：整行点按在回阅读页（默认）/回锁屏间切换。
    WakeTarget,
    /// 阅读字号：右侧三段按钮直选 16/20/24px，点标题区
    /// 循环下一档。20/24 缺 TF 字库时行内小字提示回退
    /// 16px、档位保留（降级判定在 reader-core）。
    FontSize,
    /// 防烧屏熄屏：整行点按循环档位 1/3/5/10 分钟/关
    /// （默认 5 分钟，机制见 reader-core screen_guard）。
    ScreenTimeout,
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
    /// FPS/CPU 性能 overlay：整行点按开/关（默认开，
    /// 右下角小字，口径见 reader-core perf）。
    PerfOverlay,
}

/// 设置页行（顺序即显示顺序）。
pub const SETTINGS_ROWS: [SettingsRow; 9] = [
    SettingsRow::Pin,
    SettingsRow::WakeTarget,
    SettingsRow::FontSize,
    SettingsRow::ScreenTimeout,
    SettingsRow::Wifi,
    SettingsRow::WifiScanTimeout,
    SettingsRow::SyncServer,
    SettingsRow::Sync,
    SettingsRow::PerfOverlay,
];

impl SettingsRow {
    pub fn title(self) -> &'static str {
        match self {
            SettingsRow::Pin => "锁屏 PIN",
            SettingsRow::WakeTarget => "深睡唤醒",
            SettingsRow::FontSize => "阅读字号",
            SettingsRow::ScreenTimeout => "防烧屏熄屏",
            SettingsRow::Wifi => "Wi-Fi 网络",
            SettingsRow::WifiScanTimeout => "Wi-Fi 扫描时长",
            SettingsRow::SyncServer => "同步服务器",
            SettingsRow::Sync => "手动同步",
            SettingsRow::PerfOverlay => "FPS / CPU 显示",
        }
    }
}

/// 第 `index` 行区域（整宽留 PAGE_MARGIN 边距）。
pub fn settings_row_rect(index: usize) -> (u16, u16, u16, u16) {
    (
        PAGE_MARGIN,
        SETTINGS_ROW_Y0 + index as u16 * SETTINGS_ROW_STRIDE,
        LCD_WIDTH - 2 * PAGE_MARGIN,
        SETTINGS_ROW_H,
    )
}

/// 设置页命中测试：点中哪一行。行间间距不命中（防误触）。
pub fn settings_row_at(x: u16, y: u16) -> Option<SettingsRow> {
    SETTINGS_ROWS.iter().enumerate().find_map(|(index, row)| {
        let (rx, ry, rw, rh) = settings_row_rect(index);
        (x >= rx && x < rx + rw && y >= ry && y < ry + rh).then_some(*row)
    })
}

/// 设置行文字左 padding（标题与副标题同左缘）。
pub const SETTINGS_ROW_TEXT_PAD_LEFT: u16 = 14;
/// 设置行文字右 padding：副标题（如手动同步的长状态文案）
/// 截断时右缘离行框至少这么远，不许贴右框/溢出。比左
/// padding 大一档，因为截断省略号贴框最显挤。
pub const SETTINGS_ROW_TEXT_PAD_RIGHT: u16 = 24;

/// 设置页提示横幅（Wi-Fi/服务器不可用等点按反馈）：覆盖
/// 最后一行（手动同步行）整行，底部三键不遮。设置页七行
/// 已占满纵向空间，没有空位放常驻提示行，横幅只能做
/// 覆盖式 toast；下一次设置点按先清掉它再执行动作，
/// 不会把手动同步入口长期挡住。
pub fn settings_notice_rect() -> Rect {
    let (x, y, w, h) = settings_row_rect(SETTINGS_ROWS.len() - 1);
    Rect::new(x, y, w, h)
}

/// 字号行在 SETTINGS_ROWS 中的下标（分段几何锚点）。
pub const FONT_SIZE_ROW_INDEX: usize = 2;
/// 字号分段按钮宽（高 = 行高 40，间距 6）：三段
/// 52x3 + 6x2 = 168，x=132..300，右缘留 8px。
pub const FONT_SIZE_SEGMENT_W: u16 = 56;
pub const FONT_SIZE_SEGMENT_GAP: u16 = 8;
pub const FONT_SIZE_SEGMENT_X0: u16 = 112;

/// 第 `index` 个字号分段按钮区域（0=16px，1=20px，2=24px）。
pub fn font_size_segment_rect(index: usize) -> Rect {
    let (_, row_y, _, _) = settings_row_rect(FONT_SIZE_ROW_INDEX);
    Rect::new(
        FONT_SIZE_SEGMENT_X0 + index as u16 * (FONT_SIZE_SEGMENT_W + FONT_SIZE_SEGMENT_GAP),
        row_y,
        FONT_SIZE_SEGMENT_W,
        SETTINGS_ROW_H,
    )
}

/// 字号分段命中：点中哪一档。段间间距与标题区返回 None
/// （标题区由 main 按整行点按循环下一档处理）。
pub fn font_size_at(x: u16, y: u16) -> Option<crate::FontSize> {
    crate::FontSize::ALL
        .iter()
        .enumerate()
        .find_map(|(index, tier)| {
            font_size_segment_rect(index)
                .contains(x, y)
                .then_some(*tier)
        })
}

/// 设置页底部三键：0=深色模式切换，1=已充满重置电量
/// （电量估计校准，reader-core battery），2=返回书架。
/// 八行已占满纵向空间，电量校准入口与深色/返回同排
/// 底部大键（各 96x40px，几何见 three_button_rect），
/// 不挤占设置行。
pub fn settings_bottom_rect(index: usize) -> Rect {
    three_button_rect(index, 424)
}

/// FPS/CPU overlay 区域：右下角小 pill（x 200..316，
/// y 460..478）。只盖阅读页脚右提示（overlay 开时该
/// 提示不画）与设置底部键最下 4px，不遮关键按钮主体；
/// 主屏电源键止于 y=452，不重叠。x 已 4 对齐可窗口直推。
pub fn perf_overlay_rect() -> Rect {
    Rect::new(200, 460, 116, 18)
}

// ---- Wi-Fi 屏命中（几何在 reader-core，这里做状态分发）----
//
// Wi-Fi 屏子状态由 WifiFlow 决定：Idle/Scanning=列表屏，
// EnteringPassword=键盘屏，Connecting/Connected/Failed=
// 连接状态屏。按钮/行/键盘几何全部来自 reader-core
// （wifi_*_rect / keyboard_area），保证画的和点的是同一套。

use crate::keyboard::{
    input_box_rect, keyboard_area, keyboard_key_at, reveal_button_rect, TextInput, TextKey,
};
use crate::wifi::{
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
// 同步屏：状态横幅 + 三个纵向按钮（开始同步/服务器
// 地址/返回；token 硬编码、无输入入口，见 sync 模块）。
// 按钮矩形复用 sync-client 的 sync_button_rect 公式
// （y = 126 + index*48）取前三个，返回键上移到第 3 位，
// 画的和点的是同一套。进屏不联网。

/// 同步屏按钮数：开始同步 / 服务器地址 / 返回。
pub const SYNC_BUTTON_COUNT: usize = 4;

/// 同步屏一次点按的语义，main 按此调 SyncService/WifiService。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncTap {
    /// 开始同步（手动触发，唯一联网入口）。
    Start,
    /// 服务器地址（进英文键盘，明文）。
    ServerAddress,
    /// USB 串口传书（进传书屏，PC 脚本经 COM 口发书）。
    UsbUpload,
    /// 返回设置页。
    Back,
}

/// 同步屏命中测试。
pub fn sync_tap_at(x: u16, y: u16) -> Option<SyncTap> {
    (0..SYNC_BUTTON_COUNT)
        .find(|&index| sync_button_rect(index).contains(x, y))
        .map(|index| match index {
            0 => SyncTap::Start,
            1 => SyncTap::ServerAddress,
            2 => SyncTap::UsbUpload,
            _ => SyncTap::Back,
        })
}

// ---- USB 传书屏几何 ----
// 开始接收 / 返回两键（与同步屏按钮同几何公式下移），
// 接收中整屏只剩「取消」一键（cancel_button_rect 同位）。

/// 传书屏按钮：0=开始接收，1=返回同步屏。
pub fn upload_button_rect(index: usize) -> crate::Rect {
    sync_button_rect(index + 1)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UploadTap {
    Start,
    Back,
}

pub fn upload_tap_at(x: u16, y: u16) -> Option<UploadTap> {
    if upload_button_rect(0).contains(x, y) {
        Some(UploadTap::Start)
    } else if upload_button_rect(1).contains(x, y) {
        Some(UploadTap::Back)
    } else {
        None
    }
}

// ---- 书架 / 搜索结果 / 一键更新屏几何 ----
//
// 书架逻辑（Maicy 2027-01-02 定）：默认「本地书」页，进书架
// 自动扫 TF 卡已有 .txt 并直接展示；「在线书」页只放搜索加入
// /下载的书。两页按钮各减到必要：
//   本地书：重新扫描 TF 卡 / 设置
//   在线书：搜索新书 / 更新章节 / 设置
// 目录在阅读菜单、回主屏用统一返回键、点书直接阅读，
// 不再在书架堆目录/阅读/主屏键。

use crate::Rect;

/// 书架分区：本地书（TF 卡 .txt 导入）/ 在线书（搜索加入）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShelfTab {
    #[default]
    Local,
    Online,
}

impl ShelfTab {
    /// 这本书属于本分区吗（本地导入书只进本地页）。
    pub fn matches(self, is_local_import: bool) -> bool {
        matches!(
            (self, is_local_import),
            (ShelfTab::Local, true) | (ShelfTab::Online, false)
        )
    }
}

/// 列表每页行数。
pub const LIBRARY_PAGE_ROWS: usize = 4;
/// 列表行高（56px，书名+来源/章数两行字）。
pub const LIBRARY_ROW_H: u16 = 56;
const LIBRARY_ROW_STRIDE: u16 = LIBRARY_ROW_H + 8;
const LIBRARY_ROWS_Y0: u16 = 170;

/// 分区切换键：0=本地书，1=在线书。
pub fn shelf_tab_rect(index: usize) -> Rect {
    Rect::new(12 + index as u16 * 152, 40, 144, BUTTON_H)
}

/// 当前分区操作键几何。本地页 2 键（重新扫描 TF 卡宽键+
/// 设置），在线页 3 键（搜索新书/更新章节/设置）。
pub fn shelf_action_rect(tab: ShelfTab, index: usize) -> Rect {
    match (tab, index) {
        (ShelfTab::Local, 0) => Rect::new(12, 98, 194, BUTTON_H),
        (ShelfTab::Local, _) => Rect::new(216, 98, 92, BUTTON_H),
        (ShelfTab::Online, _) => three_button_rect(index, 98),
    }
}

/// 搜索结果「返回书架」整宽按钮（与分区行同 y）。
pub fn results_back_rect() -> Rect {
    Rect::new(12, 40, LCD_WIDTH - 24, BUTTON_H)
}

/// 列表第 `visible` 行区域（整宽留 12px 边距）。
pub fn library_row_rect(visible: usize) -> Rect {
    Rect::new(
        12,
        LIBRARY_ROWS_Y0 + visible as u16 * LIBRARY_ROW_STRIDE,
        LCD_WIDTH - 24,
        LIBRARY_ROW_H,
    )
}

/// 翻页按钮：0=上一页，1=下一页（等宽，间距 8）。
pub fn library_page_button_rect(index: usize) -> Rect {
    Rect::new(12 + index as u16 * 152, 426, 144, BUTTON_H)
}

/// 列表命中：点中本页第几行（行间间距不命中）。
pub fn library_row_at(x: u16, y: u16, visible_count: usize) -> Option<usize> {
    (0..visible_count.min(LIBRARY_PAGE_ROWS))
        .find(|&visible| library_row_rect(visible).contains(x, y))
}

/// 书架屏一次点按的语义，main 按此分发。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShelfTap {
    /// 切分区（本地书/在线书）。
    Tab(ShelfTab),
    /// 本地页：重新扫描 TF 卡 .txt 导入。
    Rescan,
    /// 在线页：搜索新书。
    Search,
    /// 在线页：更新已加入书的章节。
    SyncUpdate,
    Settings,
    /// 点中本页第几行（main 按分区换算成书架下标）。
    Row(usize),
    PrevPage,
    NextPage,
}

pub fn shelf_tap_at(tab: ShelfTab, x: u16, y: u16, visible_count: usize) -> Option<ShelfTap> {
    for (index, target) in [ShelfTab::Local, ShelfTab::Online].into_iter().enumerate() {
        if shelf_tab_rect(index).contains(x, y) {
            return Some(ShelfTap::Tab(target));
        }
    }
    let actions: &[ShelfTap] = match tab {
        ShelfTab::Local => &[ShelfTap::Rescan, ShelfTap::Settings],
        ShelfTab::Online => &[ShelfTap::Search, ShelfTap::SyncUpdate, ShelfTap::Settings],
    };
    for (index, tap) in actions.iter().enumerate() {
        if shelf_action_rect(tab, index).contains(x, y) {
            return Some(*tap);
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

// ---- 一键更新屏几何 ----
//
// 书架「更新」先进本屏选下载方式（进屏不联网）：
// 大横幅（本地/远端汇总或进度细节）+ 说明行 + 三个
// 纵向按钮（同步更新·每本100章 / 强制下载全部 /
// 返回书架，40px 高）。点下载键才自动连 Wi-Fi 阻塞
// 执行，期间点按不处理、进度靠回调刷屏；失败后第一
// 键变「重试更新」续跑上一轮（范围/强制口径不变）。

/// 更新屏大横幅区域。
pub fn update_banner_rect() -> Rect {
    Rect::new(12, 44, LCD_WIDTH - 24, 104)
}

/// 更新屏按钮数：同步更新（或重试）/ 强制下载全部 / 返回书架。
pub const UPDATE_BUTTON_COUNT: usize = 3;

/// 更新屏纵向按钮：第 `index` 个，高 40px、间距 8px。
pub fn update_button_rect(index: usize) -> Rect {
    Rect::new(12, 172 + index as u16 * 60, LCD_WIDTH - 24, BUTTON_H)
}

/// 更新屏一次点按的语义。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpdateTap {
    /// 同步更新（普通更新，每本单次最多 100 章）；
    /// 上一轮失败时为重试续跑。
    SyncUpdate,
    /// 强制下载全部（书架全部书，远端缺失一次下完）。
    ForceAll,
    Back,
}

pub fn update_tap_at(x: u16, y: u16) -> Option<UpdateTap> {
    (0..UPDATE_BUTTON_COUNT)
        .find(|&index| update_button_rect(index).contains(x, y))
        .map(|index| match index {
            0 => UpdateTap::SyncUpdate,
            1 => UpdateTap::ForceAll,
            _ => UpdateTap::Back,
        })
}

// ---- 读完下载提醒屏几何 ----
//
// 阅读末页试图进下一章、本地无而远端还有时弹出
// （reader-core DownloadPrompt）：大横幅（本地/远端
// 章数）+ 说明行 + 四个纵向按钮，顺序与
// crate::DownloadChoice 一致（再下100章 /
// 强制下载全部 / 返回书架 / 继续停留），40px 高。
// 不自动联网，点下载键才走同步更新流程。

/// 提醒屏按钮数（与 DownloadChoice 四路一致）。
pub const DOWNLOAD_PROMPT_BUTTON_COUNT: usize = 4;

/// 提醒屏纵向按钮：第 `index` 个，高 40px、间距 8px。
pub fn download_prompt_button_rect(index: usize) -> Rect {
    Rect::new(12, 164 + index as u16 * 60, LCD_WIDTH - 24, BUTTON_H)
}

/// 提醒屏一次点按的语义（命中即对应 DownloadChoice）。
pub fn download_prompt_choice_at(x: u16, y: u16) -> Option<crate::DownloadChoice> {
    use crate::DownloadChoice;
    [
        DownloadChoice::Next100,
        DownloadChoice::ForceAll,
        DownloadChoice::BackToShelf,
        DownloadChoice::Stay,
    ]
    .into_iter()
    .enumerate()
    .find_map(|(index, choice)| {
        download_prompt_button_rect(index)
            .contains(x, y)
            .then_some(choice)
    })
}

// ---- 搜索屏（拼音输入法 + 英文键盘）几何 ----
//
// 顶栏 → 关键词框（左）+「英文上屏」键（右）→ 拼音
// 候选栏（上页/5 候选大键/下页）→ 英文键盘。输入法
// 总高 ≤ 半屏 240px（Maicy 2026-12-25）：候选栏 36px
// (y=240) + 间隙 6px + 键盘 192px (y=282..474) + 贴底
// 边距 6px = 240px；关键词框在上半屏不被遮挡。
// 字母进拼音缓冲点候选上屏；「英文上屏」把缓冲原样
// 上屏（英文/拼音片段关键词）；确认键 = 开始搜索，
// 缓冲未上屏时拼在关键词尾一起搜。

/// 搜索屏候选每页个数（与 PinyinIme page_size 一致）。
pub const SEARCH_CANDIDATE_PAGE_SIZE: u8 = 5;
/// 关键词输入框。
pub fn search_box_rect() -> Rect {
    Rect::new(12, 40, 184, 52)
}
/// 「英文上屏」按钮。
pub fn search_english_rect() -> Rect {
    Rect::new(208, 40, 100, 52)
}
/// 候选栏区域。
pub fn search_candidate_bar_rect() -> Rect {
    Rect::new(8, 228, LCD_WIDTH - 16, 44)
}
/// 候选栏翻页键：0=上页，1=下页。
pub fn search_candidate_page_rect(index: usize) -> Rect {
    if index == 0 {
        Rect::new(8, 228, 40, 44)
    } else {
        Rect::new(272, 228, 40, 44)
    }
}
/// 第 `index` 个候选字键（40×36）。
pub fn search_candidate_rect(index: usize) -> Rect {
    Rect::new(52 + index as u16 * 44, 228, 40, 44)
}
/// 搜索屏键盘区域（与标准键盘区一致，键高 36px，半屏约束）。
pub fn search_keyboard_area() -> Rect {
    Rect::new(6, 280, 308, 192)
}

/// 搜索屏一次点按的语义（键盘键走 TextKey）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchTap {
    EnglishCommit,
    Candidate(usize),
    PrevCandidates,
    NextCandidates,
    Key(crate::keyboard::TextKey),
}

pub fn search_tap_at(
    keyboard: &crate::keyboard::TextInput,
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
    crate::keyboard::keyboard_key_at(&keys, x, y).map(SearchTap::Key)
}

// ---- 电源菜单（主屏「电源」键进入）----
//
// 板子无电源键：熄屏休眠=关背光+断 Wi-Fi、触摸唤醒；
// 关机=deep sleep 无唤醒源，RESET/拔插 USB 恢复（USB
// 供电时拔线即断电）。几何与命中共用。

/// 主屏底部「电源 · 休眠 / 关机」整宽键。
pub fn home_power_rect() -> Rect {
    Rect::new(PAGE_MARGIN, 404, LCD_WIDTH - 2 * PAGE_MARGIN, BUTTON_H)
}

/// 电源菜单按钮：0=熄屏休眠，1=关机，2=返回主屏。
pub fn power_button_rect(index: usize) -> Rect {
    Rect::new(
        PAGE_MARGIN,
        190 + index as u16 * 64,
        LCD_WIDTH - 2 * PAGE_MARGIN,
        52,
    )
}

pub fn power_button_at(x: u16, y: u16) -> Option<usize> {
    (0..3).find(|&index| power_button_rect(index).contains(x, y))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn center(r: crate::Rect) -> (u16, u16) {
        (r.x + r.w / 2, r.y + r.h / 2)
    }

    #[test]
    fn every_button_center_hits_itself() {
        // 画的和点的是同一套：每个按钮矩形中心必须命中自身语义。
        for i in 0..3 {
            let (x, y) = center(power_button_rect(i));
            assert_eq!(power_button_at(x, y), Some(i));
            let (x, y) = center(sync_button_rect(i));
            assert!(sync_tap_at(x, y).is_some());
            let (x, y) = center(update_button_rect(i));
            assert!(update_tap_at(x, y).is_some());
            let (x, y) = center(download_prompt_button_rect(i));
            assert!(download_prompt_choice_at(x, y).is_some());
        }
        for tab in [ShelfTab::Local, ShelfTab::Online] {
            let actions = if tab == ShelfTab::Local { 2 } else { 3 };
            for i in 0..actions {
                let (x, y) = center(shelf_action_rect(tab, i));
                assert!(
                    shelf_tap_at(tab, x, y, 0).is_some(),
                    "shelf {tab:?} action {i}"
                );
            }
        }
        for (i, tab) in [ShelfTab::Local, ShelfTab::Online].into_iter().enumerate() {
            let (x, y) = center(shelf_tab_rect(i));
            assert_eq!(
                shelf_tap_at(ShelfTab::Local, x, y, 0),
                Some(ShelfTap::Tab(tab))
            );
        }
        assert!(ShelfTab::Local.matches(true) && !ShelfTab::Local.matches(false));
        assert!(ShelfTab::Online.matches(false) && !ShelfTab::Online.matches(true));
        assert_eq!(ShelfTab::default(), ShelfTab::Local);
        for i in 0..SETTINGS_ROWS.len() {
            let (x, y, w, h) = settings_row_rect(i);
            assert_eq!(
                settings_row_at(x + w / 2, y + h / 2),
                Some(SETTINGS_ROWS[i])
            );
        }
        for i in 0..LIBRARY_PAGE_ROWS {
            let (x, y) = center(library_row_rect(i));
            assert_eq!(library_row_at(x, y, LIBRARY_PAGE_ROWS), Some(i));
            let (x, y) = center(directory_row_rect(i));
            assert!(directory_list_tap_at(x, y, DIRECTORY_PAGE_ROWS).is_some());
        }
    }

    #[test]
    fn reading_tap_zones() {
        assert_eq!(classify_reading_tap(10, 240), Some(TapZone::PrevPage));
        assert_eq!(classify_reading_tap(160, 240), Some(TapZone::Menu));
        assert_eq!(classify_reading_tap(310, 240), Some(TapZone::NextPage));
        assert_eq!(classify_reading_tap(160, 10), Some(TapZone::Menu));
        assert_eq!(classify_reading_tap(310, 470), Some(TapZone::NextPage));
    }

    #[test]
    fn touch_targets_meet_48px() {
        assert!(MIN_TOUCH_TARGET_H >= 48 && BUTTON_H >= 48 && LIST_ROW_H >= 48);
        for i in 0..3 {
            assert!(power_button_rect(i).h >= 48);
            assert!(sync_button_rect(i).h >= 48);
        }
    }
}

// ---- 阅读菜单 overlay / 统一返回 / 二次确认 ----

/// 统一返回键：顶栏左上固定位（所有有返回路径的屏共用）。
pub fn back_button_rect() -> crate::Rect {
    crate::Rect::new(8, 2, 72, 32)
}

/// 阅读菜单按钮数：返回书架/目录/字号/设置/关闭。
pub const READING_MENU_BUTTONS: usize = 5;
pub fn reading_menu_button_rect(index: usize) -> crate::Rect {
    crate::Rect::new(40, 120 + index as u16 * 60, 240, 48)
}
pub fn reading_menu_button_at(x: u16, y: u16) -> Option<usize> {
    (0..READING_MENU_BUTTONS).find(|&i| reading_menu_button_rect(i).contains(x, y))
}

/// 二次确认按钮：0=确认（危险色）/1=取消。
pub fn confirm_button_rect(index: usize) -> crate::Rect {
    crate::Rect::new(40, 260 + index as u16 * 60, 240, 48)
}
pub fn confirm_button_at(x: u16, y: u16) -> Option<usize> {
    (0..2).find(|&i| confirm_button_rect(i).contains(x, y))
}

/// 联网阻塞取消键（下载/搜索进度屏底部整宽）。
pub fn cancel_button_rect() -> crate::Rect {
    crate::Rect::new(40, 400, 240, 48)
}
