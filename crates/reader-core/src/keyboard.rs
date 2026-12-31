//! 英文全键盘输入法：Wi-Fi 密码与同步服务器地址共用同一套纯逻辑。
//!
//! 为什么单独做全键盘而不是复用数字键盘：Wi-Fi 密码与服务器地址都
//! 含大小写字母、数字与符号，数字键盘（[`crate::num_input`]）表达
//! 不了；拼音/手写又远超需求，所以只做英文 QWERTY + 符号页。
//! 本模块只管布局、状态、输入缓冲与命中测试，绘制归 sim/固件，
//! 两边共用这里的几何，避免「画的和点的不是同一个键」。
//!
//! # 布局取舍（320px 宽的硬约束）
//!
//! 手机键盘一行 10 个字母键，320px 屏宽下：左右边距各 6px、键间
//! 间隙 2px 时每键宽 `(320 - 12 - 9*2) / 10 = 29px`，达不到
//! 32px，更达不到数字键盘的 56px。备选方案都更差：
//!
//! - 减少列数（如 7 列字母序分页）：键能宽到 42px，但字母位置与
//!   手机键盘完全不同，找字母慢、还要翻页，输一次密码更折磨。
//! - 间隙拉到规范的 6px：键宽只剩 25px，误触更严重。
//! - 横屏：整机是竖屏阅读器，键盘横过来与握持/阅读方向冲突。
//!
//! 因此接受 29px 键宽。键高原取 52px，2026-12-25 Maicy 要求输入法
//! 最多占屏幕一半（≤240px），键高降到 36px、行距 3px，键盘区
//! 192px；拼音候选栏 36px（y=240，固件 search_candidate_bar_rect），
//! 间隙 6px，合计 234px（加贴底边距 6px 正好半屏）。大控件原则让位于半屏约束，docs/ui.md 已登记。
//! 触摸落点在垂直方向容错大；间隙 2px 是死区，点进间隙不输入、
//! 不会误出相邻字符。`asdf` 行只有 9 键，拉伸到 32~33px 宽；
//! Shift/退格占 1.5 个键位宽（44px），空格/确认更宽。数字排常驻
//! 顶行（密码与 IP 地址里数字太常用，切符号页找数字不可接受），
//! 符号分「常用/更多」两页，合起来覆盖全部 ASCII 标点。
//!
//! # Shift 语义
//!
//! 点一次 Shift = 下一个字母大写（单次），连点两次 = Caps 锁定，
//! 锁定后再点 = 取消，和手机键盘一致。单次 Shift 只被字母消耗：
//! 先按 Shift 再按数字/空格/符号，大写意图保留到下一个字母。
//! 切符号页时 Shift 复位，避免回字母页时莫名大写。

use alloc::string::String;
use alloc::vec::Vec;

use crate::num_input::Rect;

/// 键盘键高（px）。半屏约束（≤240px）下取 36，见模块文档。
pub const KEY_HEIGHT_PX: u16 = 36;
/// 键间水平间隙（px）。10 列布局下只能给 2，理由见模块文档；
/// 这是「按钮间距 ≥6px」规范的唯一例外，docs/ui.md 有登记。
pub const KEY_GAP_X_PX: u16 = 2;
/// 键间垂直间隙（px）。半屏约束下收紧到 3。
pub const KEY_GAP_Y_PX: u16 = 3;
/// 10 列行里单个字母/数字键的宽度（px），320 宽下的推导见模块文档。
pub const LETTER_KEY_WIDTH_PX: u16 = 29;
/// 键盘行数：数字 / qwerty / asdf / Shift+zxcv / 功能行。
pub const KEYBOARD_ROWS: usize = 5;
/// Wi-Fi 密码长度上限（WPA 口令最长 63 字符）。
pub const MAX_PASSWORD_CHARS: usize = 63;
/// 同步服务器地址长度上限（URL 一般远短于此，留足余量）。
pub const MAX_SERVER_ADDRESS_CHARS: usize = 128;

/// 键盘在 320×480 屏上的标准区域：左右边距 6px，贴底边距 6px，
/// 高 `5*36 + 4*3 = 192px`（半屏约束），上方留给标题/输入框/
/// 提示行，输入内容不被键盘遮挡。
pub fn keyboard_area() -> Rect {
    Rect::new(6, 280, 308, 192)
}

/// 保持键高 ≥[`KEY_HEIGHT_PX`] 所需的最小键盘区域高度：
/// `5*36 + 4*3 = 192px`。
pub fn keyboard_min_height() -> u16 {
    (KEYBOARD_ROWS as u16 * KEY_HEIGHT_PX).saturating_add(KEY_GAP_Y_PX * (KEYBOARD_ROWS as u16 - 1))
}

/// 输入框上方标题行（显示 SSID /「服务器地址」等，纯显示不可点）。
pub fn input_label_rect() -> Rect {
    Rect::new(8, 38, 304, 24)
}

/// 输入框区域（高 44px，内含明文切换按钮）。
pub fn input_box_rect() -> Rect {
    Rect::new(12, 52, 296, 52)
}

/// 输入框右侧「显示/隐藏」按钮（64×40px ≈9.8×6.1mm）。
/// 只有密码模式才绘制/响应；明文模式下这个位置不画按钮。
pub fn reveal_button_rect() -> Rect {
    Rect::new(236, 56, 64, 44)
}

/// 输入框下方提示行（Shift 用法等，纯显示）。
pub fn input_hint_rect() -> Rect {
    Rect::new(8, 112, 304, 22)
}

/// 提示行下方错误行（如密码太短，纯显示；无错误时留空）。
pub fn input_error_rect() -> Rect {
    Rect::new(8, 136, 304, 22)
}

/// 键盘页：字母页 / 常用符号页 / 更多符号页。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum KeyboardPage {
    #[default]
    Letters,
    /// 常用符号：`!@#$%^&*()_+-=[]{};:,.<>?/'`。
    Symbols,
    /// 更多符号：`" \ | ` ~` 与服务器地址快捷串（`192.168.` 等）。
    MoreSymbols,
}

/// Shift 状态：关 / 单次大写 / Caps 锁定。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ShiftState {
    #[default]
    Off,
    /// 下一个字母大写后自动关闭。
    Once,
    /// Caps 锁定，直到再点一次 Shift。
    Locked,
}

/// 一个键盘按键的语义。布局函数产出的 `Char` 已按 Shift 解析好
/// 大小写，`press` 直接插入，不再二次变换。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TextKey {
    Char(char),
    /// 一次插入一串（如更多符号页的 `192.168.` 快捷键）。
    Text(&'static str),
    Space,
    Backspace,
    Shift,
    /// 字母页 <-> 符号页切换（底行左键，标签「符号」/「ABC」）。
    ToggleSymbols,
    /// 常用符号 <-> 更多符号切换（符号页 Shift 的位置，
    /// 标签「更多」/「常用」）。
    ToggleMoreSymbols,
    /// 密码明文显示切换（输入框右侧按钮，不在键盘网格里）。
    ToggleReveal,
    Cancel,
    Confirm,
}

/// 绘制分类：sim/固件据此选颜色，逻辑层不关心具体色值。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    /// 字母/数字/符号/快捷串。
    Normal,
    /// Shift/退格/切页/取消/空格等功能键。
    Function,
    /// Shift 已激活（单次或锁定），需要醒目提示当前状态。
    ActiveFunction,
    /// 确认键（主操作）。
    Confirm,
}

/// 输入法配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextInputConfig {
    /// 最大字符数（按 char 计，不是字节）。超限按键被忽略，
    /// 绝不静默截断——截断的密码只会连接失败还查不出原因。
    pub max_chars: usize,
    /// 密码模式：显示为圆点，可切换明文。
    pub masked: bool,
    /// 是否允许空输入确认（开放网络的空密码由 Wi-Fi 流程处理，
    /// 一般输入不允许空确认）。
    pub allow_empty: bool,
}

impl TextInputConfig {
    /// Wi-Fi 密码：最长 63 字符、圆点掩码、不允许空。
    pub fn password() -> Self {
        Self {
            max_chars: MAX_PASSWORD_CHARS,
            masked: true,
            allow_empty: false,
        }
    }

    /// 普通明文输入（如服务器地址）：不掩码、不允许空。
    pub fn plain(max_chars: usize) -> Self {
        Self {
            max_chars,
            masked: false,
            allow_empty: false,
        }
    }
}

/// 确认被拒绝的原因。缓冲保留，用户可继续编辑。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextInvalidReason {
    Empty,
}

/// 喂一个按键的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TextInputOutcome {
    /// 状态变了（输入/删除/切页/Shift/明文切换），需要重绘。
    Editing,
    /// 按键无效果（超长、空缓冲退格、明文模式点显示切换等）。
    Ignored,
    /// 确认完成，带走输入文本；缓冲已清空，避免密码残留在输入法里。
    Confirmed(String),
    /// 取消；缓冲与明文显示状态已清空/复位。
    Cancelled,
    /// 确认被拒绝（如空输入），仍在编辑态。
    Invalid(TextInvalidReason),
}

/// 英文键盘输入状态机。缓冲是 `String`：密码最长 63 字符，
/// 分配开销可忽略，换来预填/快捷串的简单实现。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextInput {
    config: TextInputConfig,
    buffer: String,
    page: KeyboardPage,
    shift: ShiftState,
    reveal: bool,
}

impl TextInput {
    pub fn new(config: TextInputConfig) -> Self {
        Self::with_initial(config, "")
    }

    /// 带预填值打开（如已保存密码、当前服务器地址）。
    /// 预填超长时截到上限：预填来自已保存数据，超长只可能是
    /// 损坏数据，截断后用户确认前能看见并修改。
    pub fn with_initial(config: TextInputConfig, initial: &str) -> Self {
        let buffer: String = initial.chars().take(config.max_chars).collect();
        Self {
            config,
            buffer,
            page: KeyboardPage::default(),
            shift: ShiftState::default(),
            reveal: false,
        }
    }

    /// Wi-Fi 密码输入（可预填已保存密码）。
    pub fn password(initial: &str) -> Self {
        Self::with_initial(TextInputConfig::password(), initial)
    }

    /// 同步服务器地址输入：与密码共用同一键盘，只是明文显示、
    /// 上限更长。地址合法性校验在 [`crate::wifi`]。
    pub fn server_address(initial: &str) -> Self {
        Self::with_initial(TextInputConfig::plain(MAX_SERVER_ADDRESS_CHARS), initial)
    }

    pub fn config(&self) -> &TextInputConfig {
        &self.config
    }

    /// 当前输入文本（明文）。绘制密码框请用 [`Self::display_text`]，
    /// 不要把这个打进日志。
    pub fn text(&self) -> &str {
        &self.buffer
    }

    pub fn len_chars(&self) -> usize {
        self.buffer.chars().count()
    }

    pub fn is_empty(&self) -> bool {
        self.buffer.is_empty()
    }

    pub fn page(&self) -> KeyboardPage {
        self.page
    }

    pub fn shift(&self) -> ShiftState {
        self.shift
    }

    /// 是否密码模式（掩码显示）。
    pub fn masked(&self) -> bool {
        self.config.masked
    }

    /// 密码当前是否明文显示。
    pub fn reveal(&self) -> bool {
        self.reveal
    }

    /// 输入框应显示的文本：密码模式且未切明文时每字符一个圆点，
    /// 否则原文。圆点数与字符数一致，用户能数清输了几位。
    pub fn display_text(&self) -> String {
        if self.config.masked && !self.reveal {
            "•".repeat(self.len_chars())
        } else {
            self.buffer.clone()
        }
    }

    /// 清空缓冲并复位页/Shift/明文（确认与取消后调用，
    /// 防止密码残留在输入法状态里被下一次打开带出来）。
    fn reset(&mut self) {
        self.buffer.clear();
        self.page = KeyboardPage::Letters;
        self.shift = ShiftState::Off;
        self.reveal = false;
    }

    /// 喂一个按键。
    pub fn press(&mut self, key: TextKey) -> TextInputOutcome {
        match key {
            TextKey::Char(c) => {
                if self.len_chars() >= self.config.max_chars {
                    // 超长忽略且不消耗单次 Shift：用户退格后
                    // 仍能按原意图输入大写。
                    return TextInputOutcome::Ignored;
                }
                self.buffer.push(c);
                // 单次 Shift 只被字母消耗（模块文档）：数字/符号
                // 不消耗，先 Shift 后数字再字母仍是大写。
                if self.shift == ShiftState::Once && c.is_ascii_alphabetic() {
                    self.shift = ShiftState::Off;
                }
                TextInputOutcome::Editing
            }
            TextKey::Text(s) => {
                // 快捷串要么整串插入要么忽略，半截的 `192.16`
                // 只会误导用户以为输对了。
                if self.len_chars() + s.chars().count() > self.config.max_chars {
                    return TextInputOutcome::Ignored;
                }
                self.buffer.push_str(s);
                TextInputOutcome::Editing
            }
            TextKey::Space => self.press(TextKey::Char(' ')),
            TextKey::Backspace => {
                if self.buffer.pop().is_some() {
                    TextInputOutcome::Editing
                } else {
                    TextInputOutcome::Ignored
                }
            }
            TextKey::Shift => {
                // 关 -> 单次 -> 锁定 -> 关，与手机键盘一致；
                // 没有长按事件可用，连点两次是唯一可发现的锁定方式。
                self.shift = match self.shift {
                    ShiftState::Off => ShiftState::Once,
                    ShiftState::Once => ShiftState::Locked,
                    ShiftState::Locked => ShiftState::Off,
                };
                TextInputOutcome::Editing
            }
            TextKey::ToggleSymbols => {
                self.page = match self.page {
                    KeyboardPage::Letters => KeyboardPage::Symbols,
                    KeyboardPage::Symbols | KeyboardPage::MoreSymbols => KeyboardPage::Letters,
                };
                // 切页复位 Shift：符号页没有 Shift 键，带着单次
                // 大写回字母页只会让人困惑为什么字母变大了。
                self.shift = ShiftState::Off;
                TextInputOutcome::Editing
            }
            TextKey::ToggleMoreSymbols => match self.page {
                KeyboardPage::Symbols => {
                    self.page = KeyboardPage::MoreSymbols;
                    TextInputOutcome::Editing
                }
                KeyboardPage::MoreSymbols => {
                    self.page = KeyboardPage::Symbols;
                    TextInputOutcome::Editing
                }
                // 字母页没有这个键，程序误发时忽略而不是乱跳页。
                KeyboardPage::Letters => TextInputOutcome::Ignored,
            },
            TextKey::ToggleReveal => {
                if self.config.masked {
                    self.reveal = !self.reveal;
                    TextInputOutcome::Editing
                } else {
                    TextInputOutcome::Ignored
                }
            }
            TextKey::Cancel => {
                self.reset();
                TextInputOutcome::Cancelled
            }
            TextKey::Confirm => {
                if self.buffer.is_empty() && !self.config.allow_empty {
                    TextInputOutcome::Invalid(TextInvalidReason::Empty)
                } else {
                    let text = core::mem::take(&mut self.buffer);
                    self.reset();
                    TextInputOutcome::Confirmed(text)
                }
            }
        }
    }

    /// 当前页/Shift 状态下的键盘布局（绘制与命中共用）。
    pub fn layout(&self, area: Rect) -> Vec<KeyboardKeyRect> {
        layout_keyboard(area, self.page, self.shift)
    }
}

/// 一个键的语义、位置、标签与绘制分类。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardKeyRect {
    pub key: TextKey,
    pub rect: Rect,
    pub label: String,
    pub kind: KeyKind,
}

/// 行定义：(按键, 标签, 占多少个半键位, 绘制分类)。
/// 用半键位（整行 20 个）表达 Shift 占 1.5 键、空格占 3 键等，
/// 布局时按比例分宽度，行内恰好填满区域。
type KeyDef = (TextKey, String, u16, KeyKind);

fn char_keys(chars: &str) -> Vec<KeyDef> {
    chars
        .chars()
        .map(|c| (TextKey::Char(c), String::from(c), 2, KeyKind::Normal))
        .collect()
}

fn letter_keys(letters: &str, shift: ShiftState) -> Vec<KeyDef> {
    letters
        .chars()
        .map(|c| {
            // 标签与实际插入字符一致：Shift 激活时键面直接显示
            // 大写，用户不用猜按下会出什么。
            let shown = if shift == ShiftState::Off {
                c
            } else {
                c.to_ascii_uppercase()
            };
            (
                TextKey::Char(shown),
                String::from(shown),
                2,
                KeyKind::Normal,
            )
        })
        .collect()
}

fn func_key(key: TextKey, label: &str, span_half: u16) -> KeyDef {
    (key, String::from(label), span_half, KeyKind::Function)
}

/// 底行三页共用：切页/取消/空格/句点/确认位置不变，
/// 切页时手指不用重新找确认键。句点常驻是因为服务器地址与
/// 密码里都高频，不值得为它切符号页。
fn bottom_row(page: KeyboardPage) -> Vec<KeyDef> {
    let toggle_label = match page {
        KeyboardPage::Letters => "符号",
        KeyboardPage::Symbols | KeyboardPage::MoreSymbols => "ABC",
    };
    alloc::vec![
        func_key(TextKey::ToggleSymbols, toggle_label, 4),
        func_key(TextKey::Cancel, "取消", 3),
        func_key(TextKey::Space, "空格", 6),
        (TextKey::Char('.'), String::from('.'), 2, KeyKind::Normal),
        (TextKey::Confirm, String::from("确认"), 5, KeyKind::Confirm),
    ]
}

/// 第四行左键：字母页是 Shift，符号页换成符号子页切换——
/// 符号不需要大小写，这个位置闲置不如给「更多/常用」。
fn fourth_row_left(page: KeyboardPage, shift: ShiftState) -> KeyDef {
    match page {
        KeyboardPage::Letters => {
            let kind = if shift == ShiftState::Off {
                KeyKind::Function
            } else {
                KeyKind::ActiveFunction
            };
            (TextKey::Shift, String::from("Shift"), 3, kind)
        }
        KeyboardPage::Symbols => func_key(TextKey::ToggleMoreSymbols, "更多", 3),
        KeyboardPage::MoreSymbols => func_key(TextKey::ToggleMoreSymbols, "常用", 3),
    }
}

fn rows(page: KeyboardPage, shift: ShiftState) -> Vec<Vec<KeyDef>> {
    // 数字排三页常驻：密码/IP 里数字与字母符号交替出现，
    // 为数字切页是最烦人的来回跳。
    let digits = char_keys("1234567890");
    let backspace = func_key(TextKey::Backspace, "退格", 3);
    match page {
        KeyboardPage::Letters => alloc::vec![
            digits,
            letter_keys("qwertyuiop", shift),
            letter_keys("asdfghjkl", shift),
            {
                let mut row = alloc::vec![fourth_row_left(page, shift)];
                row.extend(letter_keys("zxcvbnm", shift));
                row.push(backspace);
                row
            },
            bottom_row(page),
        ],
        KeyboardPage::Symbols => alloc::vec![
            digits,
            char_keys("!@#$%^&*()"),
            char_keys("_+-=[]{};:"),
            {
                let mut row = alloc::vec![fourth_row_left(page, shift)];
                row.extend(char_keys(",.<>?/'"));
                row.push(backspace);
                row
            },
            bottom_row(page),
        ],
        KeyboardPage::MoreSymbols => alloc::vec![
            digits,
            // 只剩 5 个标点，键位拉伸到约 60px 宽——大键总比
            // 空排好看，也更好点。
            char_keys("\"\\|`~"),
            // 服务器地址快捷串：输 IP/URL 时整串插入，
            // 省得逐字点。密码里误点也能退格逐字删。
            alloc::vec![
                (
                    TextKey::Text("192.168."),
                    String::from("192.168."),
                    5,
                    KeyKind::Normal
                ),
                (
                    TextKey::Text(".com"),
                    String::from(".com"),
                    5,
                    KeyKind::Normal
                ),
                (
                    TextKey::Text("://"),
                    String::from("://"),
                    5,
                    KeyKind::Normal
                ),
                (
                    TextKey::Text("http://"),
                    String::from("http://"),
                    5,
                    KeyKind::Normal
                ),
            ],
            {
                let mut row = alloc::vec![fourth_row_left(page, shift)];
                // 与服务器地址高频符号重复一份，输地址时不用
                // 在常用/更多两页之间来回切。
                row.extend(char_keys(",.:/-_'"));
                row.push(backspace);
                row
            },
            bottom_row(page),
        ],
    }
}

/// 按半键位比例把一行宽度分给各键（最大余数法，恰好填满）。
/// 退化区域（太窄）时键宽可以为 0，但绝不越界、不 panic。
fn distribute_widths(area_w: u32, spans: &[u16], gap: u32) -> Vec<u32> {
    let n = spans.len() as u32;
    let gaps = gap.saturating_mul(n.saturating_sub(1)).min(area_w);
    let avail = area_w - gaps;
    let total_span: u32 = spans.iter().map(|&s| u32::from(s)).sum();
    if total_span == 0 {
        return alloc::vec![0; spans.len()];
    }
    let mut widths: Vec<u32> = Vec::with_capacity(spans.len());
    let mut remainders: Vec<(u32, usize)> = Vec::with_capacity(spans.len());
    let mut used = 0u32;
    for (i, &span) in spans.iter().enumerate() {
        let scaled = avail * u32::from(span);
        widths.push(scaled / total_span);
        remainders.push((scaled % total_span, i));
        used += scaled / total_span;
    }
    // 余数像素给小数部分最大的键，同分时靠前的优先，保证确定性。
    remainders.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)));
    let mut leftover = avail - used;
    for &(_, i) in &remainders {
        if leftover == 0 {
            break;
        }
        widths[i] += 1;
        leftover -= 1;
    }
    widths
}

fn clamp_u16(v: u32) -> u16 {
    v.min(u32::from(u16::MAX)) as u16
}

/// 把键盘布局进 `area`：5 行等高（余数给靠前行），行内按半键位
/// 分宽。区域达到 [`keyboard_min_height`] 时键高 ≥36px；
/// 标准区域 [`keyboard_area`] 下键高 36px、字母键宽 29px。
pub fn layout_keyboard(area: Rect, page: KeyboardPage, shift: ShiftState) -> Vec<KeyboardKeyRect> {
    let rows = rows(page, shift);
    let area_h = u32::from(area.h);
    let gap_y = u32::from(KEY_GAP_Y_PX).min(area_h / KEYBOARD_ROWS as u32);
    let avail_h = area_h - gap_y * (KEYBOARD_ROWS as u32 - 1);
    let row_h_base = avail_h / KEYBOARD_ROWS as u32;
    let row_h_rem = avail_h % KEYBOARD_ROWS as u32;

    let mut keys = Vec::new();
    let mut y = u32::from(area.y);
    for (r, row) in rows.into_iter().enumerate() {
        let row_h = row_h_base + u32::from((r as u32) < row_h_rem);
        let spans: Vec<u16> = row.iter().map(|def| def.2).collect();
        let gap_x = u32::from(KEY_GAP_X_PX).min(u32::from(area.w) / spans.len().max(1) as u32);
        let widths = distribute_widths(u32::from(area.w), &spans, gap_x);
        let mut x = u32::from(area.x);
        for ((key, label, _, kind), width) in row.into_iter().zip(widths) {
            keys.push(KeyboardKeyRect {
                key,
                rect: Rect::new(
                    clamp_u16(x),
                    clamp_u16(y),
                    clamp_u16(width),
                    clamp_u16(row_h),
                ),
                label,
                kind,
            });
            x += width + gap_x;
        }
        y += row_h + gap_y;
    }
    keys
}

/// 触摸命中测试：点在哪个键上。键间间隙不命中（死区防误触）。
pub fn keyboard_key_at(keys: &[KeyboardKeyRect], x: u16, y: u16) -> Option<TextKey> {
    keys.iter().find(|k| k.rect.contains(x, y)).map(|k| k.key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeSet;

    fn type_text(input: &mut TextInput, text: &str) {
        for c in text.chars() {
            assert_eq!(input.press(TextKey::Char(c)), TextInputOutcome::Editing);
        }
    }

    /// 按键面标签找键并按下，模拟用户看着键盘打字。
    fn tap_label(input: &mut TextInput, label: &str) -> TextInputOutcome {
        let keys = input.layout(keyboard_area());
        let key = keys
            .iter()
            .find(|k| k.label == label)
            .unwrap_or_else(|| panic!("label {label} not on page {:?}", input.page()))
            .key;
        input.press(key)
    }

    #[test]
    fn type_password_and_confirm_clears_buffer() {
        let mut input = TextInput::password("");
        type_text(&mut input, "hunter2");
        assert_eq!(input.text(), "hunter2");
        assert_eq!(input.len_chars(), 7);
        assert_eq!(
            input.press(TextKey::Confirm),
            TextInputOutcome::Confirmed(String::from("hunter2"))
        );
        // 确认后缓冲清空，密码不残留。
        assert!(input.is_empty());
        assert_eq!(input.page(), KeyboardPage::Letters);
    }

    #[test]
    fn shift_once_capitalizes_next_letter_only() {
        let mut input = TextInput::password("");
        tap_label(&mut input, "Shift");
        assert_eq!(input.shift(), ShiftState::Once);
        // 键面标签随 Shift 变大写。
        let labels: Vec<String> = input
            .layout(keyboard_area())
            .into_iter()
            .map(|k| k.label)
            .collect();
        assert!(labels.iter().any(|l| l == "Q"));
        assert!(!labels.iter().any(|l| l == "q"));
        tap_label(&mut input, "H");
        assert_eq!(input.shift(), ShiftState::Off);
        type_text(&mut input, "ello");
        assert_eq!(input.text(), "Hello");
    }

    #[test]
    fn shift_double_tap_locks_caps_until_tapped_again() {
        let mut input = TextInput::password("");
        tap_label(&mut input, "Shift");
        tap_label(&mut input, "Shift");
        assert_eq!(input.shift(), ShiftState::Locked);
        type_text(&mut input, "ABC");
        assert_eq!(input.shift(), ShiftState::Locked);
        tap_label(&mut input, "Shift");
        assert_eq!(input.shift(), ShiftState::Off);
        type_text(&mut input, "d");
        assert_eq!(input.text(), "ABCd");
    }

    #[test]
    fn shift_once_survives_digits_space_and_symbols() {
        let mut input = TextInput::password("");
        input.press(TextKey::Shift);
        type_text(&mut input, "1");
        input.press(TextKey::Space);
        assert_eq!(input.shift(), ShiftState::Once);
        // 布局已解析大小写，模拟用户点大写键面。
        tap_label(&mut input, "A");
        assert_eq!(input.text(), "1 A");
        assert_eq!(input.shift(), ShiftState::Off);
    }

    #[test]
    fn symbol_pages_cover_all_ascii_punctuation() {
        let mut chars = BTreeSet::new();
        for page in [
            KeyboardPage::Letters,
            KeyboardPage::Symbols,
            KeyboardPage::MoreSymbols,
        ] {
            for key in layout_keyboard(keyboard_area(), page, ShiftState::Locked) {
                if let TextKey::Char(c) = key.key {
                    chars.insert(c);
                }
            }
        }
        // 全部 ASCII 标点（32 个）都要能输，Wi-Fi 密码什么符号都可能有。
        for c in "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~".chars() {
            assert!(chars.contains(&c), "missing punctuation {c:?}");
        }
        for c in "0123456789".chars() {
            assert!(chars.contains(&c), "missing digit {c}");
        }
        for c in "ABCDEFGHIJKLMNOPQRSTUVWXYZ".chars() {
            assert!(chars.contains(&c), "missing letter {c}");
        }
    }

    #[test]
    fn required_wifi_symbols_are_on_common_symbol_page() {
        // 任务点名的常用符号必须在常用符号页直接可点，不藏进更多页。
        let chars: BTreeSet<char> =
            layout_keyboard(keyboard_area(), KeyboardPage::Symbols, ShiftState::Off)
                .into_iter()
                .filter_map(|k| match k.key {
                    TextKey::Char(c) => Some(c),
                    _ => None,
                })
                .collect();
        for c in "!@#$%^&*()_+-=[]{};:,.<>?/".chars() {
            assert!(chars.contains(&c), "{c:?} not on Symbols page");
        }
    }

    #[test]
    fn page_switching_flow_and_shift_reset() {
        let mut input = TextInput::password("");
        input.press(TextKey::Shift);
        tap_label(&mut input, "符号");
        assert_eq!(input.page(), KeyboardPage::Symbols);
        assert_eq!(input.shift(), ShiftState::Off);
        tap_label(&mut input, "更多");
        assert_eq!(input.page(), KeyboardPage::MoreSymbols);
        tap_label(&mut input, "常用");
        assert_eq!(input.page(), KeyboardPage::Symbols);
        tap_label(&mut input, "ABC");
        assert_eq!(input.page(), KeyboardPage::Letters);
        // 字母页误发更多切换被忽略。
        assert_eq!(
            input.press(TextKey::ToggleMoreSymbols),
            TextInputOutcome::Ignored
        );
        assert_eq!(input.page(), KeyboardPage::Letters);
    }

    #[test]
    fn more_symbols_shortcuts_insert_whole_string() {
        let mut input = TextInput::server_address("");
        tap_label(&mut input, "符号");
        tap_label(&mut input, "更多");
        tap_label(&mut input, "192.168.");
        tap_label(&mut input, "1");
        tap_label(&mut input, ".");
        tap_label(&mut input, "1");
        tap_label(&mut input, "0");
        assert_eq!(input.text(), "192.168.1.10");
        // 快捷串超长整串忽略，不插入半截。
        let mut input = TextInput::with_initial(TextInputConfig::plain(10), "12345678");
        assert_eq!(
            input.press(TextKey::Text("192.168.")),
            TextInputOutcome::Ignored
        );
        assert_eq!(input.text(), "12345678");
    }

    #[test]
    fn backspace_space_and_cancel() {
        let mut input = TextInput::password("ab");
        input.press(TextKey::Space);
        type_text(&mut input, "c");
        assert_eq!(input.text(), "ab c");
        assert_eq!(input.press(TextKey::Backspace), TextInputOutcome::Editing);
        assert_eq!(input.text(), "ab ");
        input.press(TextKey::ToggleReveal);
        assert!(input.reveal());
        assert_eq!(input.press(TextKey::Cancel), TextInputOutcome::Cancelled);
        assert!(input.is_empty());
        assert!(!input.reveal(), "取消后明文状态复位");
        assert_eq!(input.press(TextKey::Backspace), TextInputOutcome::Ignored);
    }

    #[test]
    fn masked_display_and_reveal_toggle() {
        let mut input = TextInput::password("secret");
        assert!(input.masked());
        assert_eq!(input.display_text(), "••••••");
        assert_eq!(
            input.press(TextKey::ToggleReveal),
            TextInputOutcome::Editing
        );
        assert_eq!(input.display_text(), "secret");
        input.press(TextKey::ToggleReveal);
        assert_eq!(input.display_text(), "••••••");
        // 明文模式没有显示切换，忽略且原文显示。
        let mut plain = TextInput::server_address("http://x");
        assert!(!plain.masked());
        assert_eq!(plain.display_text(), "http://x");
        assert_eq!(
            plain.press(TextKey::ToggleReveal),
            TextInputOutcome::Ignored
        );
    }

    #[test]
    fn max_chars_enforced_without_truncation() {
        let mut input = TextInput::password("");
        for _ in 0..MAX_PASSWORD_CHARS {
            input.press(TextKey::Char('a'));
        }
        assert_eq!(input.len_chars(), MAX_PASSWORD_CHARS);
        assert_eq!(input.press(TextKey::Char('b')), TextInputOutcome::Ignored);
        assert_eq!(input.len_chars(), MAX_PASSWORD_CHARS);
        // 预填超长截到上限。
        let long = "x".repeat(200);
        let input = TextInput::password(&long);
        assert_eq!(input.len_chars(), MAX_PASSWORD_CHARS);
    }

    #[test]
    fn empty_confirm_invalid_unless_allowed() {
        let mut input = TextInput::password("");
        assert_eq!(
            input.press(TextKey::Confirm),
            TextInputOutcome::Invalid(TextInvalidReason::Empty)
        );
        // 拒绝后仍可继续输入。
        type_text(&mut input, "a");
        assert_eq!(
            input.press(TextKey::Confirm),
            TextInputOutcome::Confirmed(String::from("a"))
        );
        let mut open = TextInput::with_initial(
            TextInputConfig {
                allow_empty: true,
                ..TextInputConfig::password()
            },
            "",
        );
        assert_eq!(
            open.press(TextKey::Confirm),
            TextInputOutcome::Confirmed(String::new())
        );
    }

    #[test]
    fn canonical_geometry_big_tall_keys() {
        let area = keyboard_area();
        assert_eq!(area, Rect::new(6, 280, 308, 192));
        assert!(area.h <= 240, "键盘区不得超过半屏");
        for page in [
            KeyboardPage::Letters,
            KeyboardPage::Symbols,
            KeyboardPage::MoreSymbols,
        ] {
            let keys = layout_keyboard(area, page, ShiftState::Off);
            for key in &keys {
                assert_eq!(key.rect.h, KEY_HEIGHT_PX, "{:?}", key.label);
                assert!(key.rect.h >= KEY_HEIGHT_PX);
                assert!(key.rect.x >= area.x && key.rect.right() <= area.right());
                assert!(key.rect.y >= area.y && key.rect.bottom() <= area.bottom());
            }
            // 每行恰好填满区域宽度，行间不重叠。
            for row in 0..KEYBOARD_ROWS {
                let y = area.y + row as u16 * (KEY_HEIGHT_PX + KEY_GAP_Y_PX);
                let row_keys: Vec<_> = keys.iter().filter(|k| k.rect.y == y).collect();
                assert_eq!(row_keys.first().unwrap().rect.x, area.x);
                assert_eq!(row_keys.last().unwrap().rect.right(), area.right());
            }
        }
        // 字母键宽 29px（取舍见模块文档），asdf 行 9 键拉伸更宽，
        // Shift/退格 44px，空格/确认是底行最宽的键。
        let keys = layout_keyboard(area, KeyboardPage::Letters, ShiftState::Off);
        let width_of = |label: &str| {
            keys.iter()
                .find(|k| k.label == label)
                .unwrap_or_else(|| panic!("no key {label}"))
                .rect
                .w
        };
        assert_eq!(width_of("q"), LETTER_KEY_WIDTH_PX);
        assert_eq!(width_of("1"), LETTER_KEY_WIDTH_PX);
        assert!((32..=33).contains(&width_of("a")));
        assert_eq!(width_of("Shift"), 44);
        assert_eq!(width_of("退格"), 44);
        assert_eq!(width_of("空格"), 90);
        assert_eq!(width_of("确认"), 75);
        assert_eq!(width_of("符号"), 60);
        assert_eq!(width_of("取消"), 45);
    }

    #[test]
    fn hit_testing_centers_and_gaps() {
        let keys = layout_keyboard(keyboard_area(), KeyboardPage::Letters, ShiftState::Off);
        for key in &keys {
            let cx = key.rect.x + key.rect.w / 2;
            let cy = key.rect.y + key.rect.h / 2;
            assert_eq!(
                keyboard_key_at(&keys, cx, cy),
                Some(key.key),
                "{}",
                key.label
            );
        }
        // 键间 2px 间隙是死区，不误触相邻键。
        let q = keys.iter().find(|k| k.label == "q").unwrap();
        assert_eq!(keyboard_key_at(&keys, q.rect.right(), q.rect.y + 1), None);
        assert_eq!(keyboard_key_at(&keys, 0, 0), None);
    }

    #[test]
    fn min_height_guarantees_key_height_and_degenerate_area_is_safe() {
        assert_eq!(keyboard_min_height(), 192);
        let keys = layout_keyboard(
            Rect::new(6, 282, 308, keyboard_min_height()),
            KeyboardPage::Letters,
            ShiftState::Off,
        );
        assert!(keys.iter().all(|k| k.rect.h >= KEY_HEIGHT_PX));
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 10, 10),
            Rect::new(300, 460, 20, 20),
        ] {
            let keys = layout_keyboard(area, KeyboardPage::Symbols, ShiftState::Off);
            for key in &keys {
                assert!(key.rect.right() <= area.right().max(key.rect.x));
                assert!(key.rect.bottom() <= area.bottom().max(key.rect.y));
            }
        }
    }

    #[test]
    fn input_chrome_geometry_meets_tap_minimums() {
        // 输入框与明文切换按钮都是可点区域，高 ≥40px；
        // 键盘不与输入区重叠。
        assert!(input_box_rect().h >= 40);
        assert!(reveal_button_rect().h >= 40);
        assert!(reveal_button_rect().y >= input_box_rect().y);
        assert!(reveal_button_rect().bottom() <= input_box_rect().bottom());
        assert!(input_error_rect().bottom() <= keyboard_area().y);
        assert_eq!(keyboard_area().bottom(), 472);
    }
}
