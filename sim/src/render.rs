//! Screen renderers mirroring the UI spec (docs/ui.md) and the HTML
//! preview (docs/ui-preview.html): 320x480, paper #f7f3ea, 30px status
//! bar on top, 44px bottom nav (e-book screens only; lock/home have
//! none — the home grid *is* the navigation).
//!
//! Screen flow: lock (4-digit PIN, skipped entirely when no PIN is
//! set) -> home (2x2 app grid, 电子书 first, placeholders route to a
//! 敬请期待 page) -> e-book (书架/阅读/目录/设置). Deep-sleep wake
//! target is a setting: back to the reading page (default) or back
//! to the lock screen. See docs/ui.md for the full state table.
//!
//! Size rules (Maicy 2026-12-26, by physical panel size:
//! visible ≈73.4×49mm, 1px≈0.153mm):
//!   * main tappable areas are 40-46px tall (≈6.1-7.0mm);
//!   * list rows are 40px (44px for two-line shelf rows);
//!   * numeric keypads are standard phone layout 3x4
//!     (1 2 3 / 4 5 6 / 7 8 9 / func 0 backspace, 0 centered);
//!     catalog jump geometry comes from reader-core layout_keypad,
//!     lock PIN mirrors firmware ui constants;
//!   * home app tiles are 140x140px, 14px margins, 12px gaps;
//!   * reading page-turn hot zones are the left/right thirds of the
//!     body area (106px each), middle third opens the menu.
//!
//! Reading body: 16px font, 19px line height, 8px margins =>
//! 304px text width = ~19 full-width chars/line, 21 lines/page
//! (30 top + 21*19 body + 44 bottom = 473 of 480px).
//!
//! 英文键盘与 Wi-Fi 屏直接使用 crates/reader-core 的状态机与几何
//! （`reader_core::keyboard` / `reader_core::wifi`），sim 只负责把
//! 状态画出来，与固件共用同一套布局/命中。分页、章节数据与数字
//! 输入仍是占位绘制（TODO(reader-core integration)）。

use crate::fb::{Color, Framebuffer, HEIGHT, WIDTH};
use reader_core::keyboard::{
    input_box_rect, input_error_rect, input_hint_rect, input_label_rect, keyboard_area,
    reveal_button_rect, KeyKind, KeyboardPage, ShiftState, TextInput,
};
use reader_core::num_input::Rect as CoreRect;
use reader_core::wifi::{
    wifi_back_button_rect, wifi_row_rect, wifi_scan_button_rect, wifi_server_button_rect,
    wifi_status_button_rect, WifiFlow, WifiState, WIFI_VISIBLE_ROWS,
};

use sync_client::{sync_button_rect, sync_status_banner_rect, SyncFlow, SyncState};

use crate::font::TextRenderer;
use crate::layout::Page;

// ---- Shared geometry (docs/ui.md) ------------------------------------

pub const TOP_BAR_H: i32 = 30;
pub const BOTTOM_NAV_H: i32 = 44;
pub const MARGIN: f32 = 8.0;
/// Minimum height of any tappable area.
pub const MIN_TAP_H: i32 = 40;
/// Minimum list-row height (bookshelf / chapters / settings).
pub const LIST_ROW_H: i32 = 44;

/// Reading body font size / line height / lines per page.
pub const BODY_PX: f32 = 16.0;
pub const LINE_H: f32 = 19.0;
pub const LINES_PER_PAGE: usize = 21;

pub fn body_width() -> f32 {
    WIDTH as f32 - MARGIN * 2.0 // 304px = 19 chars at 16px
}

pub fn lines_per_page() -> usize {
    LINES_PER_PAGE
}

// ---- Page-turn hot zones ---------------------------------------------
//
// Left third = previous page, right third = next page, middle third =
// menu. Zones cover the body area only; taps on the status bar or the
// bottom nav never turn a page. 320 = 106 + 108 + 106.

// Used by window-mode clicks and (later) firmware touch handling;
// dead in the default offscreen build.
#[allow(dead_code)]
pub const HOT_ZONE_W: i32 = WIDTH as i32 / 3; // 106
#[allow(dead_code)]
pub const HOT_NEXT_X: i32 = WIDTH as i32 - HOT_ZONE_W; // 214

#[allow(dead_code)] // window-mode clicks; see HOT_ZONE_W note
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapZone {
    PrevPage,
    Menu,
    NextPage,
    /// Status bar / bottom nav: handled by their own controls.
    Chrome,
}

/// Classify a reading-screen tap at panel coordinates `(x, y)`.
#[allow(dead_code)] // window-mode clicks; see HOT_ZONE_W note
pub fn tap_zone(x: i32, y: i32) -> TapZone {
    if !(TOP_BAR_H..HEIGHT as i32 - BOTTOM_NAV_H).contains(&y) {
        return TapZone::Chrome;
    }
    if x < HOT_ZONE_W {
        TapZone::PrevPage
    } else if x >= HOT_NEXT_X {
        TapZone::NextPage
    } else {
        TapZone::Menu
    }
}

// ---- Shared chrome ----------------------------------------------------

/// Status bar: title left, time/battery placeholders right.
/// (Battery is a placeholder: on device the level comes from the
/// battery pack's own indicator — GPIO5 reads a fake full charge, see
/// docs/hardware.md. The sim just reserves the space.)
fn draw_top_bar(fb: &mut Framebuffer, renderer: &TextRenderer, title: &str) {
    let baseline = 20.0;
    renderer.draw_text(fb, title, MARGIN, baseline, 13.0, fb.theme.ink);
    let status = "21:36 · 电量 --%";
    let w = renderer.text_width(status, 12.0);
    renderer.draw_text(
        fb,
        status,
        WIDTH as f32 - MARGIN - w,
        baseline,
        12.0,
        fb.theme.muted,
    );
    fb.hline(0, TOP_BAR_H - 1, WIDTH as i32, fb.theme.border);
}

/// One bottom-nav cell. `active` marks the current screen.
struct NavCell<'a> {
    label: &'a str,
    active: bool,
}

/// Bottom nav: equal-width cells, each BOTTOM_NAV_H (44px) tall.
fn draw_bottom_nav(fb: &mut Framebuffer, renderer: &TextRenderer, cells: &[NavCell<'_>]) {
    let top = HEIGHT as i32 - BOTTOM_NAV_H;
    fb.fill_rect(0, top, WIDTH as i32, BOTTOM_NAV_H, fb.theme.nav_bg);
    fb.hline(0, top, WIDTH as i32, fb.theme.border);
    let cell_w = WIDTH as f32 / cells.len() as f32;
    for (i, cell) in cells.iter().enumerate() {
        let x = cell_w * i as f32;
        if i > 0 {
            fb.vline(x as i32, top, BOTTOM_NAV_H, fb.theme.border);
        }
        if cell.active {
            let iw = 56;
            fb.fill_rounded_rect(
                x as i32 + (cell_w as i32 - iw) / 2,
                top + 6,
                iw,
                BOTTOM_NAV_H - 12,
                reader_core::theme::radius::NAV_INDICATOR,
                fb.theme.primary_container,
            );
        }
        let color = if cell.active {
            fb.theme.on_primary_container
        } else {
            fb.theme.ink
        };
        let w = renderer.text_width(cell.label, 15.0);
        renderer.draw_text(
            fb,
            cell.label,
            x + (cell_w - w) / 2.0,
            top as f32 + 28.0,
            15.0,
            color,
        );
    }
}

// ---- Reading screen ---------------------------------------------------

/// Render one reading page. `page_idx` is 0-based; `total_pages` >= 1.
pub fn render_page(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    book_title: &str,
    chapter_title: &str,
    page: &Page,
    page_idx: usize,
    total_pages: usize,
) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, &format!("{book_title} · {chapter_title}"));

    // Body: first baseline leaves ~1px under the status bar; the last
    // (21st) baseline lands at 30 + 17 + 20*19 = 427, above the nav.
    let mut baseline = TOP_BAR_H as f32 + 17.0;
    for line in page.lines.iter().take(LINES_PER_PAGE) {
        if !line.is_empty() {
            renderer.draw_text(fb, line, MARGIN, baseline, BODY_PX, fb.theme.ink);
        }
        baseline += LINE_H;
    }

    // Whole-book progress line directly above the bottom nav.
    let progress = if total_pages > 0 {
        (page_idx + 1) as f32 / total_pages as f32
    } else {
        0.0
    };
    let bar_y = HEIGHT as i32 - BOTTOM_NAV_H - 3;
    fb.fill_rect(0, bar_y, WIDTH as i32, 3, fb.theme.border);
    fb.fill_rect(
        0,
        bar_y,
        (WIDTH as f32 * progress) as i32,
        3,
        fb.theme.accent,
    );

    // Bottom nav: 主屏 | 书架 | 目录 | progress (display) | 设置.
    // The progress cell is display-only (it replaces the 阅读 tab on
    // this screen); the four buttons are 56px wide and 44px tall.
    // Drawn manually because cell widths differ.
    let top = HEIGHT as i32 - BOTTOM_NAV_H;
    fb.fill_rect(0, top, WIDTH as i32, BOTTOM_NAV_H, fb.theme.nav_bg);
    fb.hline(0, top, WIDTH as i32, fb.theme.border);
    let cells: [(&str, f32, f32, f32); 5] = [
        ("主屏", 0.0, 56.0, 15.0),
        ("书架", 56.0, 56.0, 15.0),
        ("目录", 112.0, 56.0, 15.0),
        ("", 168.0, 96.0, 12.0), // progress text, filled below
        ("设置", 264.0, 56.0, 15.0),
    ];
    let progress_text = format!(
        "第 {} / {} 页 · {:.0}%",
        page_idx + 1,
        total_pages,
        progress * 100.0
    );
    for (i, (label, x, w, px)) in cells.iter().enumerate() {
        if i > 0 {
            fb.vline(*x as i32, top, BOTTOM_NAV_H, fb.theme.border);
        }
        let (text, color) = if i == 3 {
            (progress_text.as_str(), fb.theme.muted)
        } else {
            (*label, fb.theme.ink)
        };
        let tw = renderer.text_width(text, *px);
        renderer.draw_text(fb, text, x + (w - tw) / 2.0, top as f32 + 28.0, *px, color);
    }
}

// ---- Bookshelf screen -------------------------------------------------
//
// 9 rows x 44px under the 30px top bar, 44px bottom nav (书架 active):
// 30 + 9*44 + 44 = 470 of 480px. Each row: title (16px) + author /
// progress (12px muted), whole row tappable.

/// Render the bookshelf: `books` are (title, author, progress).
pub fn render_shelf(fb: &mut Framebuffer, renderer: &TextRenderer, books: &[(&str, &str, &str)]) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, "书架");
    for (i, (title, author, progress)) in books.iter().take(9).enumerate() {
        let y = TOP_BAR_H + i as i32 * LIST_ROW_H;
        if i == 0 {
            fb.fill_rounded_rect(
                8,
                y,
                WIDTH as i32 - 16,
                LIST_ROW_H,
                reader_core::theme::radius::CARD,
                fb.theme.highlight,
            );
        }
        let title = truncate_text(renderer, title, 16.0, 176.0);
        renderer.draw_text(
            fb,
            &title,
            MARGIN + 6.0,
            y as f32 + 22.0,
            16.0,
            fb.theme.ink,
        );
        let meta = format!("{author} · {progress}");
        let meta = truncate_text(renderer, &meta, 12.0, 176.0);
        renderer.draw_text(
            fb,
            &meta,
            MARGIN + 6.0,
            y as f32 + 38.0,
            12.0,
            fb.theme.muted,
        );
        if i == 0 {
            let tag = "在读";
            let tw = renderer.text_width(tag, 12.0);
            let tag_x = WIDTH as i32 - MARGIN as i32 - 6 - tw as i32 - 16;
            fb.fill_rounded_rect(
                tag_x,
                y + 13,
                tw as i32 + 16,
                18,
                reader_core::theme::radius::CHIP,
                fb.theme.accent,
            );
            renderer.draw_text(
                fb,
                tag,
                tag_x as f32 + 8.0,
                y as f32 + 26.0,
                12.0,
                fb.theme.on_accent,
            );
        }
        fb.hline(0, y + LIST_ROW_H - 1, WIDTH as i32, fb.theme.border);
    }
    draw_bottom_nav(
        fb,
        renderer,
        &[
            NavCell {
                label: "主屏",
                active: false,
            },
            NavCell {
                label: "书架",
                active: true,
            },
            NavCell {
                label: "目录",
                active: false,
            },
            NavCell {
                label: "阅读",
                active: false,
            },
            NavCell {
                label: "设置",
                active: false,
            },
        ],
    );
}

// ---- Catalog screens (chapter list + chapter-jump keypad) -------------
//
// Firmware directory has two states (docs/ui.md「目录跳章」):
// list (7 chapter rows/page, tap a row to jump) and jump
// (input box + standard phone keypad). The keypad MUST be the
// standard phone layout 1 2 3 / 4 5 6 / 7 8 9 / 取消 0 退格
// with 0 centered, plus a full-width confirm bar — geometry
// and input logic are reader-core num_input (layout_keypad /
// NumInput), shared with the firmware; the old sim-only
// 5-column x 3-row keypad is gone. Two states because a
// 4-row keypad at 64x44px keys plus confirm bar and input box.

/// Jump-state keypad area (mirrors firmware ui::directory_keypad_area).
pub const KEYPAD_X: i32 = 58;
pub const KEYPAD_Y: i32 = 104;
pub const KEYPAD_W: i32 = 204;
pub const KEYPAD_H: i32 = 240;
pub const KEY_GAP: i32 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    Digit(u8),
    Backspace,
    Cancel,
    Confirm,
    /// Lock screen only: clear all PIN digits entered so far.
    Clear,
}

/// One key's rectangle plus what tapping it means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeyRect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub action: KeyAction,
    pub label: &'static str,
}

/// All 13 jump keys from reader-core geometry: the 3x4 grid
/// `1 2 3 / 4 5 6 / 7 8 9 / 取消 0 退格` then the full-width
/// 确认跳章 bar.
pub fn key_rects() -> [KeyRect; 13] {
    let layout = reader_core::layout_keypad(
        CoreRect::new(
            KEYPAD_X as u16,
            KEYPAD_Y as u16,
            KEYPAD_W as u16,
            KEYPAD_H as u16,
        ),
        KEY_GAP as u16,
    );
    let mut keys = [KeyRect {
        x: 0,
        y: 0,
        w: 0,
        h: 0,
        action: KeyAction::Digit(0),
        label: "",
    }; 13];
    for (i, key_rect) in layout.iter().enumerate() {
        let (action, label) = match key_rect.key {
            reader_core::Key::Digit(0) => (KeyAction::Digit(0), "0"),
            reader_core::Key::Digit(1) => (KeyAction::Digit(1), "1"),
            reader_core::Key::Digit(2) => (KeyAction::Digit(2), "2"),
            reader_core::Key::Digit(3) => (KeyAction::Digit(3), "3"),
            reader_core::Key::Digit(4) => (KeyAction::Digit(4), "4"),
            reader_core::Key::Digit(5) => (KeyAction::Digit(5), "5"),
            reader_core::Key::Digit(6) => (KeyAction::Digit(6), "6"),
            reader_core::Key::Digit(7) => (KeyAction::Digit(7), "7"),
            reader_core::Key::Digit(8) => (KeyAction::Digit(8), "8"),
            reader_core::Key::Digit(_) => (KeyAction::Digit(9), "9"),
            reader_core::Key::Cancel => (KeyAction::Cancel, "取消"),
            reader_core::Key::Backspace => (KeyAction::Backspace, "退格"),
            reader_core::Key::Confirm => (KeyAction::Confirm, "确认跳章"),
        };
        keys[i] = KeyRect {
            x: i32::from(key_rect.rect.x),
            y: i32::from(key_rect.rect.y),
            w: i32::from(key_rect.rect.w),
            h: i32::from(key_rect.rect.h),
            action,
            label,
        };
    }
    keys
}

/// Hit-test a tap against the jump keypad; `None` = gap / outside.
#[allow(dead_code)]
pub fn key_at(x: i32, y: i32) -> Option<KeyAction> {
    key_rects()
        .iter()
        .find(|k| x >= k.x && x < k.x + k.w && y >= k.y && y < k.y + k.h)
        .map(|k| k.action)
}

/// Draw the jump keypad (standard phone layout + confirm bar).
pub fn draw_keypad(fb: &mut Framebuffer, renderer: &TextRenderer) {
    draw_keypad_keys(fb, renderer, &key_rects(), false);
}

/// Draw an arbitrary key set (jump keypad / lock PIN keypad).
/// `disabled` greys every key out (lock-screen cooldown: taps ignored
/// until the countdown ends, docs/ui.md「锁屏冷却」).
pub fn draw_keypad_keys(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    keys: &[KeyRect],
    disabled: bool,
) {
    for key in keys {
        let (bg, fg, px) = if disabled {
            let px = if matches!(key.action, KeyAction::Digit(_)) {
                20.0
            } else {
                16.0
            };
            (fb.theme.nav_bg, fb.theme.muted, px)
        } else {
            match key.action {
                KeyAction::Digit(_) => (fb.theme.surface, fb.theme.ink, 20.0),
                KeyAction::Backspace | KeyAction::Cancel | KeyAction::Clear => {
                    (fb.theme.nav_bg, fb.theme.ink, 16.0)
                }
                KeyAction::Confirm => (fb.theme.accent, fb.theme.on_accent, 16.0),
            }
        };
        fb.fill_rounded_rect(
            key.x,
            key.y,
            key.w,
            key.h,
            reader_core::theme::radius::KEY,
            bg,
        );
        fb.stroke_rounded_rect(
            key.x,
            key.y,
            key.w,
            key.h,
            reader_core::theme::radius::KEY,
            fb.theme.border,
        );
        let w = renderer.text_width(key.label, px);
        renderer.draw_text(
            fb,
            key.label,
            key.x as f32 + (key.w as f32 - w) / 2.0,
            key.y as f32 + key.h as f32 / 2.0 + px * 0.36,
            px,
            fg,
        );
    }
}

/// Catalog list state (mirrors firmware): action row
/// （跳章输入/返回阅读/返回书架）, hint line, seven chapter
/// rows (40px, current highlighted), prev/next page buttons.
/// `chapters` are `(number, title)` rows for this page.
pub fn render_catalog_list(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    book_title: &str,
    total_chapters: usize,
    chapters: &[(usize, &str)],
    current_chapter: usize,
) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, &format!("目录 · {book_title}"));
    for (index, label) in ["跳章输入", "返回阅读", "返回书架"].iter().enumerate() {
        draw_big_button(
            fb,
            renderer,
            CoreRect::new(8 + index as u16 * 104, 32, 96, 40),
            label,
            index == 0,
        );
    }
    let hint = format!("本地 {total_chapters} 章 · 当前第 {current_chapter} 章 · 点行跳章");
    draw_centered(fb, renderer, &hint, 86.0, 13.0, fb.theme.muted);
    for (i, (number, title)) in chapters.iter().take(7).enumerate() {
        let y = 92 + i as i32 * (40 + 6);
        let current = *number == current_chapter;
        fb.fill_rounded_rect(
            8,
            y,
            WIDTH as i32 - 16,
            40,
            reader_core::theme::radius::CARD,
            if current {
                fb.theme.highlight
            } else {
                fb.theme.surface
            },
        );
        fb.stroke_rounded_rect(
            8,
            y,
            WIDTH as i32 - 16,
            40,
            reader_core::theme::radius::CARD,
            if current {
                fb.theme.accent
            } else {
                fb.theme.border
            },
        );
        let row_title = format!("第{number}章 {title}");
        renderer.draw_text(fb, &row_title, 22.0, y as f32 + 27.0, 16.0, fb.theme.ink);
        if current {
            let tag = "当前";
            let tw = renderer.text_width(tag, 12.0);
            let tag_x = WIDTH as i32 - 18 - tw as i32 - 16;
            fb.fill_rounded_rect(
                tag_x,
                y + 13,
                tw as i32 + 16,
                18,
                reader_core::theme::radius::CHIP,
                fb.theme.accent,
            );
            renderer.draw_text(
                fb,
                tag,
                tag_x as f32 + 8.0,
                y as f32 + 26.0,
                12.0,
                fb.theme.on_accent,
            );
        }
    }
    draw_big_button(
        fb,
        renderer,
        CoreRect::new(8, 416, 148, MIN_TAP_H as u16),
        "上一页",
        false,
    );
    draw_big_button(
        fb,
        renderer,
        CoreRect::new(164, 416, 148, MIN_TAP_H as u16),
        "下一页",
        false,
    );
}

/// Catalog jump state (mirrors firmware): input box (40px),
/// hint line, standard phone keypad + confirm bar. `input`
/// is the digits typed so far; out-of-range confirms are
/// rejected by reader-core NumInput with the buffer kept.
pub fn render_catalog_jump(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    book_title: &str,
    input: &str,
    total_chapters: usize,
    _chapters: &[(usize, &str)],
    current_chapter: usize,
) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, &format!("目录 · {book_title}"));

    // Jump input box: 跳到第 [128] 章        本地共 256 章
    let input_y = 32;
    fb.fill_rounded_rect(
        8,
        input_y,
        WIDTH as i32 - 16,
        40,
        reader_core::theme::radius::CARD,
        fb.theme.surface,
    );
    fb.stroke_rounded_rect(
        8,
        input_y,
        WIDTH as i32 - 16,
        40,
        reader_core::theme::radius::CARD,
        fb.theme.border,
    );
    let baseline = input_y as f32 + 27.0;
    let mut pen = renderer.draw_text(fb, "跳到第 ", 22.0, baseline, 16.0, fb.theme.ink);
    pen = renderer.draw_text(fb, input, pen, baseline + 2.0, 20.0, fb.theme.accent);
    renderer.draw_text(fb, " 章", pen, baseline, 16.0, fb.theme.ink);
    let total = format!("本地共 {total_chapters} 章");
    let tw = renderer.text_width(&total, 13.0);
    renderer.draw_text(
        fb,
        &total,
        WIDTH as f32 - 22.0 - tw,
        baseline,
        13.0,
        fb.theme.muted,
    );
    let hint = format!("当前第 {current_chapter} 章 · 未下载章不能跳 · 取消回目录列表");
    draw_centered(fb, renderer, &hint, 92.0, 13.0, fb.theme.muted);

    draw_keypad(fb, renderer);
}

// ---- Lock screen (4-digit PIN) ----------------------------------------
//
// Only shown when a PIN has been set in 设置; with no PIN (the
// default) boot goes straight to the home screen and this screen is
// skipped entirely. The PIN itself is never stored — only a fixed
// domain-separated FNV hash (no random salt; reader-core pin) —
// and this is a casual-access barrier, not real encryption
// (a 4-digit space is tiny; docs/ui.md「锁屏 PIN 规则」).
//
// Wrong PIN: dots shake and clear. Escalating cooldown (iPhone-style):
// from the 3rd consecutive wrong entry the keypad locks for
// 1min -> 5min -> 10min (capped); during cooldown the keypad is
// greyed out, taps are ignored, and the remaining time counts down
// on screen. The wrong-entry count and cooldown state live in NVS so
// a reboot cannot bypass them; with no reliable RTC the countdown
// runs on accumulated powered-on time (power-off time does not
// count). A correct PIN resets the counter. The input/cooldown state
// machine itself belongs to reader-core/firmware later; the sim only
// draws placeholder states and exposes hit-test geometry.
//
// Layout is the standard phone keypad (3 cols x 4 rows:
// 1 2 3 / 4 5 6 / 7 8 9 / 清空 0 退格), same geometry as firmware
// ui::pin_keypad_keys; clock/date/PIN dots live above it, hint below.

pub const PIN_LEN: usize = 4;
/// PIN dot diameter / center spacing.
pub const PIN_DOT_D: i32 = 14;
pub const PIN_DOT_GAP: i32 = 30;
pub const PIN_DOTS_Y: i32 = 176;

/// Consecutive wrong entries before cooldown starts, and the
/// cooldown ladder in seconds (3rd wrong -> 1min, 4th -> 5min,
/// 5th and beyond -> 10min cap). Placeholder constants for the
/// firmware state machine; the sim only renders the cooldown state.
// Consumed by the firmware/reader-core state machine later; in the
// sim they are exercised by unit tests only.
#[allow(dead_code)]
pub const COOLDOWN_AFTER_WRONG: u32 = 3;
#[allow(dead_code)]
pub const COOLDOWN_LADDER_SECS: [u32; 3] = [60, 300, 600];

/// Cooldown seconds for the `wrong_count`-th consecutive wrong entry
/// (0 = no cooldown yet). Correct entry resets the count to 0.
#[allow(dead_code)] // firmware state machine; unit-tested here
pub fn cooldown_secs(wrong_count: u32) -> u32 {
    if wrong_count < COOLDOWN_AFTER_WRONG {
        0
    } else {
        let idx = (wrong_count - COOLDOWN_AFTER_WRONG) as usize;
        COOLDOWN_LADDER_SECS[idx.min(COOLDOWN_LADDER_SECS.len() - 1)]
    }
}

/// Lock-screen PIN keypad geometry (mirrors firmware ui constants).
pub const PIN_KEY_W: i32 = 64;
pub const PIN_KEY_H: i32 = 44;
pub const PIN_KEY_GAP: i32 = 6;
pub const PIN_KEYPAD_X: i32 = 58;
pub const PIN_KEYPAD_Y: i32 = 236;

/// Lock-screen keys: standard phone layout, 12 keys
/// `1 2 3 / 4 5 6 / 7 8 9 / 清空 0 退格`. Entering the 4th digit
/// submits automatically; there is no confirm key.
pub fn lock_key_rects() -> [KeyRect; 12] {
    let cell = |col: i32, row: i32, action: KeyAction, label: &'static str| KeyRect {
        x: PIN_KEYPAD_X + col * (PIN_KEY_W + PIN_KEY_GAP),
        y: PIN_KEYPAD_Y + row * (PIN_KEY_H + PIN_KEY_GAP),
        w: PIN_KEY_W,
        h: PIN_KEY_H,
        action,
        label,
    };
    [
        cell(0, 0, KeyAction::Digit(1), "1"),
        cell(1, 0, KeyAction::Digit(2), "2"),
        cell(2, 0, KeyAction::Digit(3), "3"),
        cell(0, 1, KeyAction::Digit(4), "4"),
        cell(1, 1, KeyAction::Digit(5), "5"),
        cell(2, 1, KeyAction::Digit(6), "6"),
        cell(0, 2, KeyAction::Digit(7), "7"),
        cell(1, 2, KeyAction::Digit(8), "8"),
        cell(2, 2, KeyAction::Digit(9), "9"),
        cell(0, 3, KeyAction::Clear, "清空"),
        cell(1, 3, KeyAction::Digit(0), "0"),
        cell(2, 3, KeyAction::Backspace, "退格"),
    ]
}

/// Hit-test a tap against the lock keypad; `None` = gap / outside.
/// During cooldown the firmware ignores taps entirely.
#[allow(dead_code)]
pub fn lock_key_at(x: i32, y: i32) -> Option<KeyAction> {
    lock_key_rects()
        .iter()
        .find(|k| x >= k.x && x < k.x + k.w && y >= k.y && y < k.y + k.h)
        .map(|k| k.action)
}

fn fill_circle(fb: &mut Framebuffer, cx: i32, cy: i32, r: i32, color: Color) {
    for y in cy - r..=cy + r {
        for x in cx - r..=cx + r {
            if (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r {
                fb.blend(x, y, color, 1.0);
            }
        }
    }
}

fn draw_centered(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    text: &str,
    baseline: f32,
    px: f32,
    color: Color,
) {
    let w = renderer.text_width(text, px);
    renderer.draw_text(fb, text, (WIDTH as f32 - w) / 2.0, baseline, px, color);
}

/// Lock screen placeholder state. `entered` = digits typed so far
/// (0..=4, dots filled); `error` = just entered a wrong PIN (dots
/// cleared, red hint — the shake itself is firmware animation);
/// `cooldown_secs` = Some(remaining) while the keypad is locked out
/// (greyed keys + countdown line, dots empty).
pub fn render_lock(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    entered: usize,
    error: bool,
    cooldown_secs: Option<u32>,
) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, "已锁定");

    // Clock + date placeholders (real time source TBD, docs/hardware.md).
    draw_centered(fb, renderer, "21:36", 96.0, 44.0, fb.theme.ink);
    draw_centered(fb, renderer, "12 月 24 日", 120.0, 15.0, fb.theme.muted);
    draw_centered(fb, renderer, "输入四位数 PIN", 148.0, 16.0, fb.theme.ink);

    // PIN dots: filled accent = entered, hollow ring = empty.
    let entered = if error || cooldown_secs.is_some() {
        0
    } else {
        entered.min(PIN_LEN)
    };
    let first_cx = WIDTH as i32 / 2 - (PIN_LEN as i32 - 1) * PIN_DOT_GAP / 2;
    for i in 0..PIN_LEN {
        let cx = first_cx + i as i32 * PIN_DOT_GAP;
        if i < entered {
            fill_circle(fb, cx, PIN_DOTS_Y, PIN_DOT_D / 2, fb.theme.accent);
        } else {
            fill_circle(fb, cx, PIN_DOTS_Y, PIN_DOT_D / 2, fb.theme.border);
            fill_circle(fb, cx, PIN_DOTS_Y, PIN_DOT_D / 2 - 2, fb.theme.bg);
        }
    }

    // Status line between dots and keypad (keypad top = KEYPAD_Y).
    if let Some(remaining) = cooldown_secs {
        let text = format!(
            "输错次数过多，请在 {}:{:02} 后重试",
            remaining / 60,
            remaining % 60
        );
        draw_centered(fb, renderer, &text, 220.0, 15.0, fb.theme.accent);
    } else if error {
        draw_centered(
            fb,
            renderer,
            "密码错误，请重试",
            212.0,
            15.0,
            fb.theme.accent,
        );
    }

    draw_keypad_keys(fb, renderer, &lock_key_rects(), cooldown_secs.is_some());

    // Below-keypad hint (display only, not tappable).
    let hint = if cooldown_secs.is_some() {
        "冷却期间键盘禁用，重启不能绕过"
    } else {
        "默认无密码时自动跳过本屏"
    };
    draw_centered(fb, renderer, hint, 462.0, 13.0, fb.theme.muted);
}

// ---- Home screen (app grid) -------------------------------------------
//
// 2x2 grid of tiles, 140x140px each, 14px side margins, 12px gaps
// (14 + 140 + 12 + 140 + 14 = 320; grid y 96..388). First tile
// is 电子书; the rest are placeholders (2048 etc. reserved) that route
// to a 敬请期待 page. Tiles come from a static app registry concept:
// {id, name, glyph, color, enabled} — adding an app means adding a
// registry entry plus its screen; disabled entries show 敬请期待.
// The registry/state machine proper belongs to firmware/reader-core
// later; the sim draws placeholder tiles and exposes hit geometry.

pub const TILE_SIZE: i32 = 140;
pub const TILE_GAP: i32 = 12;
pub const TILE_GRID_X: i32 = 14;
pub const TILE_GRID_Y: i32 = 96;

/// One home-screen app tile (placeholder registry entry).
pub struct AppTile {
    pub name: &'static str,
    pub sub: &'static str,
    /// Big glyph drawn in the icon block (no image assets on device).
    pub glyph: &'static str,
    /// False = placeholder slot, tapping opens the 敬请期待 page.
    pub enabled: bool,
}

pub const HOME_APPS: [AppTile; 4] = [
    AppTile {
        name: "电子书",
        sub: "书架 · 阅读",
        glyph: "书",
        enabled: true,
    },
    AppTile {
        name: "2048",
        sub: "敬请期待",
        glyph: "2",
        enabled: false,
    },
    AppTile {
        name: "小游戏",
        sub: "敬请期待",
        glyph: "游",
        enabled: false,
    },
    AppTile {
        name: "小工具",
        sub: "敬请期待",
        glyph: "具",
        enabled: false,
    },
];

/// Tile rectangles in registry order (row-major 2x2).
pub fn app_tile_rects() -> [(i32, i32, i32, i32); 4] {
    let mut rects = [(0, 0, TILE_SIZE, TILE_SIZE); 4];
    for (i, rect) in rects.iter_mut().enumerate() {
        let col = i as i32 % 2;
        let row = i as i32 / 2;
        rect.0 = TILE_GRID_X + col * (TILE_SIZE + TILE_GAP);
        rect.1 = TILE_GRID_Y + row * (TILE_SIZE + TILE_GAP);
    }
    rects
}

/// Hit-test a tap against the app grid; returns the registry index.
/// Consumed by touch handling once the firmware state machine lands.
#[allow(dead_code)]
pub fn app_at(x: i32, y: i32) -> Option<usize> {
    app_tile_rects()
        .iter()
        .position(|&(tx, ty, tw, th)| x >= tx && x < tx + tw && y >= ty && y < ty + th)
}

/// Home screen: status bar + 2x2 app grid + hint line. No bottom nav
/// (the grid is the navigation; e-book screens return here via the
/// 主屏 cell in their bottom nav).
pub fn render_home(fb: &mut Framebuffer, renderer: &TextRenderer) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, "主屏");
    // Title band above the grid (mirrors firmware render_home).
    draw_centered(fb, renderer, "番茄阅读器", 64.0, 22.0, fb.theme.ink);

    for (idx, (app, (x, y, w, h))) in HOME_APPS.iter().zip(app_tile_rects()).enumerate() {
        fb.fill_rounded_rect(
            x,
            y,
            w,
            h,
            reader_core::theme::radius::TILE,
            fb.theme.surface,
        );
        fb.stroke_rounded_rect(
            x,
            y,
            w,
            h,
            reader_core::theme::radius::TILE,
            fb.theme.border,
        );
        // Icon block: 56x56 color square with a glyph.
        let icon = 56;
        let ix = x + (w - icon) / 2;
        let iy = y + 18;
        let (icon_bg, glyph_color) = match idx {
            0 => (fb.theme.primary, fb.theme.on_primary),
            1 => (
                fb.theme.secondary_container,
                fb.theme.on_secondary_container,
            ),
            2 => (fb.theme.tertiary_container, fb.theme.on_tertiary_container),
            _ => (fb.theme.surface_variant, fb.theme.on_surface_variant),
        };
        fb.fill_rounded_rect(
            ix,
            iy,
            icon,
            icon,
            reader_core::theme::radius::CARD,
            icon_bg,
        );
        let gw = renderer.text_width(app.glyph, 36.0);
        renderer.draw_text(
            fb,
            app.glyph,
            ix as f32 + (icon as f32 - gw) / 2.0,
            iy as f32 + 42.0,
            36.0,
            glyph_color,
        );
        draw_centered_at(
            fb,
            renderer,
            app.name,
            (x, w),
            y as f32 + 106.0,
            20.0,
            fb.theme.ink,
        );
        let sub_color = if app.enabled {
            fb.theme.muted
        } else {
            fb.theme.accent
        };
        draw_centered_at(
            fb,
            renderer,
            app.sub,
            (x, w),
            y as f32 + 128.0,
            14.0,
            sub_color,
        );
    }

    draw_centered(
        fb,
        renderer,
        "点按方块打开应用",
        416.0,
        13.0,
        fb.theme.muted,
    );
}

/// Center text horizontally within `[x, x + w)` (`span` = `(x, w)`).
fn draw_centered_at(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    text: &str,
    span: (i32, i32),
    baseline: f32,
    px: f32,
    color: Color,
) {
    let (x, w) = span;
    let tw = renderer.text_width(text, px);
    renderer.draw_text(
        fb,
        text,
        x as f32 + (w as f32 - tw) / 2.0,
        baseline,
        px,
        color,
    );
}

// ---- Wi-Fi / 英文键盘屏（reader-core 逻辑与几何） -------------------
//
// 状态机与全部几何来自 reader_core::wifi / reader_core::keyboard，
// sim 只绘制：列表行高 40px、扫描/底部按钮高 40px、键盘键高 36px（半屏约束）
// （字母键宽 29px，320 宽下 10 列的取舍见 docs/ui.md「英文键盘」）。
// 扫描策略在状态机里：不自动扫描、手动扫一次、扫完关射频、
// 单次上限默认 30 秒（设置可改）、扫描中可取消。绘制时把射频
// 开/关写在屏上，方便离屏图自查省电状态对不对。

/// 截断文本到最大像素宽，超出加省略号。SSID/地址都可能超长，
/// 宁可截断显示也不能画出屏外或压住右侧标签。
fn truncate_text(renderer: &TextRenderer, text: &str, px: f32, max_w: f32) -> String {
    if renderer.text_width(text, px) <= max_w {
        return text.to_string();
    }
    let mut out = String::new();
    for ch in text.chars() {
        let candidate = format!("{out}{ch}…");
        if renderer.text_width(&candidate, px) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

/// 取文本尾部能放下的部分（输入框显示：光标在末尾，
/// 长密码/地址要看得见刚输入的尾巴，而不是开头）。
fn tail_text(renderer: &TextRenderer, text: &str, px: f32, max_w: f32) -> String {
    if renderer.text_width(text, px) <= max_w {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    for start in 0..chars.len() {
        let tail: String = chars[start..].iter().collect();
        if renderer.text_width(&tail, px) <= max_w {
            return tail;
        }
    }
    String::new()
}

/// 大按钮：primary 用强调色（主操作），否则浅底。高度由调用方
/// 几何保证 ≥40px，这里只管画。
fn draw_big_button(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    rect: CoreRect,
    label: &str,
    primary: bool,
) {
    let (bg, fg) = if primary {
        (fb.theme.accent, fb.theme.on_accent)
    } else {
        (fb.theme.surface, fb.theme.ink)
    };
    fb.fill_rounded_rect(
        rect.x as i32,
        rect.y as i32,
        rect.w as i32,
        rect.h as i32,
        reader_core::theme::radius::CARD,
        bg,
    );
    fb.stroke_rounded_rect(
        rect.x as i32,
        rect.y as i32,
        rect.w as i32,
        rect.h as i32,
        reader_core::theme::radius::CARD,
        if primary {
            fb.theme.accent
        } else {
            fb.theme.border
        },
    );
    let px = 16.0;
    let w = renderer.text_width(label, px);
    renderer.draw_text(
        fb,
        label,
        rect.x as f32 + (rect.w as f32 - w) / 2.0,
        rect.y as f32 + rect.h as f32 / 2.0 + px * 0.36,
        px,
        fg,
    );
}

/// 信号格：4 根竖条，亮起的根数 = reader-core 算的 signal_bars。
fn draw_signal_bars(fb: &mut Framebuffer, right_x: i32, center_y: i32, bars: u8) {
    let bar_w = 5;
    let gap = 2;
    let heights = [6, 10, 14, 18];
    let total_w = 4 * bar_w + 3 * gap;
    let mut x = right_x - total_w;
    for (i, h) in heights.iter().enumerate() {
        let color = if (i as u8) < bars {
            fb.theme.ink
        } else {
            fb.theme.border
        };
        fb.fill_rect(x, center_y + 9 - h, bar_w, *h, color);
        x += bar_w + gap;
    }
}

/// Wi-Fi 列表屏：扫描按钮（扫描中变取消+进度）+ 网络列表
/// （行高 40px，一屏 7 行）+ 底部返回/服务器地址按钮。
/// 状态来自 reader-core 状态机，sim 不自创状态。
pub fn render_wifi_list(fb: &mut Framebuffer, renderer: &TextRenderer, flow: &WifiFlow) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, "Wi-Fi");

    // 扫描按钮：同一个按钮承担扫描/取消，标签与进度随状态变；
    // 有提示（超时/已取消/未找到）时按钮内第二行显示提示。
    let scan = wifi_scan_button_rect();
    let scanning = flow.state() == WifiState::Scanning;
    let label = if scanning {
        format!(
            "取消扫描（{} / {} 秒）",
            flow.scan_elapsed_ms() / 1000,
            flow.scan_timeout_secs()
        )
    } else if flow.networks().is_empty() {
        "扫描 Wi-Fi".to_string()
    } else {
        "重新扫描".to_string()
    };
    fb.fill_rounded_rect(
        scan.x as i32,
        scan.y as i32,
        scan.w as i32,
        scan.h as i32,
        reader_core::theme::radius::CARD,
        if scanning {
            fb.theme.highlight
        } else {
            fb.theme.accent
        },
    );
    fb.stroke_rounded_rect(
        scan.x as i32,
        scan.y as i32,
        scan.w as i32,
        scan.h as i32,
        reader_core::theme::radius::CARD,
        fb.theme.accent,
    );
    let label_color = if scanning {
        fb.theme.accent
    } else {
        fb.theme.on_accent
    };
    let notice = flow.notice();
    let label_baseline = if notice.is_some() && !scanning {
        scan.y as f32 + 25.0
    } else {
        scan.y as f32 + 36.0
    };
    let w = renderer.text_width(&label, 17.0);
    renderer.draw_text(
        fb,
        &label,
        scan.x as f32 + (scan.w as f32 - w) / 2.0,
        label_baseline,
        17.0,
        label_color,
    );
    if let Some(notice) = notice.filter(|_| !scanning) {
        let text = truncate_text(renderer, notice, 12.0, scan.w as f32 - 24.0);
        let w = renderer.text_width(&text, 12.0);
        renderer.draw_text(
            fb,
            &text,
            scan.x as f32 + (scan.w as f32 - w) / 2.0,
            scan.y as f32 + 46.0,
            12.0,
            fb.theme.on_accent,
        );
    }

    if flow.networks().is_empty() {
        // 空列表不留白屏：说明为什么空、下一步做什么。
        let main = if scanning {
            "正在扫描…"
        } else {
            "尚未扫描"
        };
        draw_centered(fb, renderer, main, 210.0, 18.0, fb.theme.ink);
        draw_centered(
            fb,
            renderer,
            "点上方按钮手动扫描一次",
            242.0,
            14.0,
            fb.theme.muted,
        );
        draw_centered(
            fb,
            renderer,
            "不自动扫描，扫完关射频省电",
            268.0,
            14.0,
            fb.theme.muted,
        );
    } else {
        for visible in 0..WIFI_VISIBLE_ROWS {
            let index = flow.scroll_offset() + visible;
            let Some(network) = flow.networks().get(index) else {
                break;
            };
            let row = wifi_row_rect(visible);
            let connected = flow.is_connected(&network.ssid);
            if connected {
                fb.fill_rounded_rect(
                    8,
                    row.y as i32,
                    WIDTH as i32 - 16,
                    row.h as i32,
                    reader_core::theme::radius::CARD,
                    fb.theme.highlight,
                );
            }
            let baseline = row.y as f32 + 35.0;
            let ssid_color = if scanning {
                fb.theme.muted
            } else {
                fb.theme.ink
            };
            let ssid = truncate_text(renderer, &network.ssid, 16.0, 168.0);
            renderer.draw_text(fb, &ssid, MARGIN + 6.0, baseline, 16.0, ssid_color);
            // 右侧：已连接/已保存标签 + 加密方式 + 信号格。
            let mut right = WIDTH as i32 - 14;
            draw_signal_bars(fb, right, row.y as i32 + 28, network.signal_bars());
            right -= 38;
            let security = network.security.label();
            let sw = renderer.text_width(security, 12.0);
            renderer.draw_text(
                fb,
                security,
                right as f32 - sw,
                baseline,
                12.0,
                fb.theme.muted,
            );
            right -= sw as i32 + 8;
            let tag = if connected {
                Some("已连接")
            } else if flow.is_saved(&network.ssid) {
                Some("已保存")
            } else {
                None
            };
            if let Some(tag) = tag {
                let tw = renderer.text_width(tag, 12.0);
                renderer.draw_text(fb, tag, right as f32 - tw, baseline, 12.0, fb.theme.accent);
            }
            fb.hline(0, row.bottom() as i32 - 1, WIDTH as i32, fb.theme.border);
        }
    }

    draw_big_button(fb, renderer, wifi_back_button_rect(), "返回", false);
    draw_big_button(fb, renderer, wifi_server_button_rect(), "服务器地址", false);

    // 底部小字：网络总数/滚动提示 + 射频状态（省电自查）。
    let total = flow.networks().len();
    let radio = if flow.radio_on() { "开" } else { "关" };
    let hint = if total > WIFI_VISIBLE_ROWS {
        format!("共 {total} 个网络 · 可滚动 · 射频{radio}")
    } else if total > 0 {
        format!("点选网络连接 · 射频{radio}")
    } else {
        format!("射频{radio} · 单次扫描上限 {} 秒", flow.scan_timeout_secs())
    };
    draw_centered(fb, renderer, &hint, 468.0, 12.0, fb.theme.muted);
}

/// 英文键盘屏：标题/标签 + 输入框（密码掩码+显示切换）+
/// 提示/错误行 + reader-core 布局的键盘。Wi-Fi 密码与同步
/// 服务器地址共用此屏，只换标题、标签与输入法实例。
pub fn render_keyboard_screen(
    fb: &mut Framebuffer,
    renderer: &TextRenderer,
    title: &str,
    label: &str,
    placeholder: &str,
    input: &TextInput,
    error: Option<&str>,
) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, title);

    let label_rect = input_label_rect();
    let label = truncate_text(renderer, label, 15.0, label_rect.w as f32);
    renderer.draw_text(
        fb,
        &label,
        label_rect.x as f32,
        label_rect.y as f32 + 17.0,
        15.0,
        fb.theme.ink,
    );

    // 输入框：显示文本尾部（光标在末尾）；密码模式右侧留
    // 显示/隐藏按钮，文本宽度相应收窄。
    let box_rect = input_box_rect();
    fb.fill_rounded_rect(
        box_rect.x as i32,
        box_rect.y as i32,
        box_rect.w as i32,
        box_rect.h as i32,
        reader_core::theme::radius::CARD,
        fb.theme.surface,
    );
    fb.stroke_rounded_rect(
        box_rect.x as i32,
        box_rect.y as i32,
        box_rect.w as i32,
        box_rect.h as i32,
        reader_core::theme::radius::CARD,
        fb.theme.border,
    );
    let text_max_w = if input.masked() {
        (reveal_button_rect().x - box_rect.x - 28) as f32
    } else {
        box_rect.w as f32 - 28.0
    };
    let baseline = box_rect.y as f32 + 37.0;
    if input.is_empty() {
        renderer.draw_text(
            fb,
            placeholder,
            box_rect.x as f32 + 14.0,
            baseline,
            16.0,
            fb.theme.muted,
        );
    } else {
        let shown = tail_text(renderer, &input.display_text(), 19.0, text_max_w);
        renderer.draw_text(
            fb,
            &shown,
            box_rect.x as f32 + 14.0,
            baseline,
            19.0,
            fb.theme.ink,
        );
        // 光标：文本尾后一根竖线，让人知道输入位置在末尾。
        let cursor_x = box_rect.x as f32 + 16.0 + renderer.text_width(&shown, 19.0);
        if cursor_x < box_rect.x as f32 + text_max_w + 14.0 {
            fb.fill_rect(
                cursor_x as i32,
                box_rect.y as i32 + 14,
                2,
                28,
                fb.theme.accent,
            );
        }
    }
    if input.masked() {
        let reveal = reveal_button_rect();
        fb.fill_rounded_rect(
            reveal.x as i32,
            reveal.y as i32,
            reveal.w as i32,
            reveal.h as i32,
            reader_core::theme::radius::CARD,
            fb.theme.nav_bg,
        );
        fb.stroke_rounded_rect(
            reveal.x as i32,
            reveal.y as i32,
            reveal.w as i32,
            reveal.h as i32,
            reader_core::theme::radius::CARD,
            fb.theme.border,
        );
        let text = if input.reveal() { "隐藏" } else { "显示" };
        let w = renderer.text_width(text, 15.0);
        renderer.draw_text(
            fb,
            text,
            reveal.x as f32 + (reveal.w as f32 - w) / 2.0,
            reveal.y as f32 + 31.0,
            15.0,
            fb.theme.ink,
        );
    }

    // 提示行随页/Shift 变；错误行单独一行红字，不与提示抢位置。
    let hint_rect = input_hint_rect();
    let hint = match (input.page(), input.shift()) {
        (KeyboardPage::Letters, ShiftState::Locked) => "大写锁定中 · 再点 Shift 取消",
        (KeyboardPage::Letters, ShiftState::Once) => "下一个字母大写 · 连点 Shift 锁定",
        (KeyboardPage::Letters, ShiftState::Off) => "Shift 点一次大写，连点两次锁定",
        (KeyboardPage::Symbols, _) => "常用符号 · 「更多」页有其余符号",
        (KeyboardPage::MoreSymbols, _) => "更多符号 · 快捷串整串插入",
    };
    renderer.draw_text(
        fb,
        hint,
        hint_rect.x as f32,
        hint_rect.y as f32 + 16.0,
        13.0,
        fb.theme.muted,
    );
    // 字数计数右对齐：接近上限时用户心里有数，不会打到一半
    // 才发现按键没反应（超限忽略）。
    let count = format!("{} / {}", input.len_chars(), input.config().max_chars);
    let cw = renderer.text_width(&count, 12.0);
    renderer.draw_text(
        fb,
        &count,
        hint_rect.right() as f32 - cw,
        hint_rect.y as f32 + 16.0,
        12.0,
        fb.theme.muted,
    );
    if let Some(error) = error {
        let error_rect = input_error_rect();
        let text = truncate_text(renderer, error, 14.0, error_rect.w as f32);
        renderer.draw_text(
            fb,
            &text,
            error_rect.x as f32,
            error_rect.y as f32 + 16.0,
            14.0,
            fb.theme.accent,
        );
    }

    // 键盘本体：几何与标签全部来自 reader-core。
    for key in input.layout(keyboard_area()) {
        let (bg, fg, border) = match key.kind {
            KeyKind::Normal => (fb.theme.surface, fb.theme.ink, fb.theme.border),
            KeyKind::Function => (fb.theme.nav_bg, fb.theme.ink, fb.theme.border),
            KeyKind::ActiveFunction => (fb.theme.highlight, fb.theme.accent, fb.theme.accent),
            KeyKind::Confirm => (fb.theme.accent, fb.theme.on_accent, fb.theme.accent),
        };
        fb.fill_rounded_rect(
            key.rect.x as i32,
            key.rect.y as i32,
            key.rect.w as i32,
            key.rect.h as i32,
            reader_core::theme::radius::CARD,
            bg,
        );
        fb.stroke_rounded_rect(
            key.rect.x as i32,
            key.rect.y as i32,
            key.rect.w as i32,
            key.rect.h as i32,
            reader_core::theme::radius::CARD,
            border,
        );
        // 字号按标签长度收：单字符大字，Shift/快捷串小字，
        // 保证标签不溢出键宽（29px 键只放单字符）。
        let label_chars = key.label.chars().count();
        let px = match label_chars {
            1 => 20.0,
            2 => 16.0,
            3..=4 => 14.0,
            _ => 12.5,
        };
        let w = renderer.text_width(&key.label, px);
        renderer.draw_text(
            fb,
            &key.label,
            key.rect.x as f32 + (key.rect.w as f32 - w) / 2.0,
            key.rect.y as f32 + key.rect.h as f32 / 2.0 + px * 0.36,
            px,
            fg,
        );
        // Shift 状态标记：单次 = 右上角圆点，锁定 = 底部横条，
        // 与提示行文字互相印证，不只靠颜色区分。
        if key.label == "Shift" {
            match input.shift() {
                ShiftState::Once => fill_circle(
                    fb,
                    key.rect.right() as i32 - 7,
                    key.rect.y as i32 + 7,
                    3,
                    fb.theme.accent,
                ),
                ShiftState::Locked => fb.fill_rect(
                    key.rect.x as i32 + 6,
                    key.rect.bottom() as i32 - 6,
                    key.rect.w as i32 - 12,
                    3,
                    fb.theme.accent,
                ),
                ShiftState::Off => {}
            }
        }
    }
}

/// Wi-Fi 连接状态屏：连接中/已连接/连接失败共用版式，
/// 大字状态 + SSID + 说明 + 纵向按钮（行高 40px）。
pub fn render_wifi_status(fb: &mut Framebuffer, renderer: &TextRenderer, flow: &WifiFlow) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, "Wi-Fi");

    let (headline, detail, buttons): (&str, String, &[(&str, bool)]) = match flow.state() {
        WifiState::Connecting => (
            "连接中…",
            "正在连接，请稍候".to_string(),
            &[("取消连接", false)],
        ),
        WifiState::Connected => (
            "已连接",
            "密码已保存，下次点选确认即可".to_string(),
            &[
                ("同步服务器", true),
                ("断开连接", false),
                ("返回列表", false),
            ],
        ),
        WifiState::Failed => (
            "连接失败",
            flow.fail_reason()
                .map(|reason| reason.message().to_string())
                .unwrap_or_else(|| "请重试".to_string()),
            &[("重试连接", true), ("修改密码", false), ("返回列表", false)],
        ),
        // 列表/扫描/输密码状态不走本屏，误调用时画列表兜底。
        _ => {
            render_wifi_list(fb, renderer, flow);
            return;
        }
    };

    let headline_color = if flow.state() == WifiState::Failed {
        fb.theme.accent
    } else {
        fb.theme.ink
    };
    draw_centered(fb, renderer, headline, 128.0, 30.0, headline_color);
    if let Some(ssid) = flow.connected_ssid().or_else(|| flow.selected_ssid()) {
        let ssid = truncate_text(renderer, ssid, 18.0, 288.0);
        draw_centered(fb, renderer, &ssid, 168.0, 18.0, fb.theme.ink);
    }
    let detail = truncate_text(renderer, &detail, 14.0, 288.0);
    draw_centered(fb, renderer, &detail, 200.0, 14.0, fb.theme.muted);
    let radio = if flow.radio_on() { "开" } else { "关" };
    draw_centered(
        fb,
        renderer,
        &format!("射频{radio}"),
        228.0,
        12.0,
        fb.theme.muted,
    );

    for (index, (label, primary)) in buttons.iter().enumerate() {
        draw_big_button(
            fb,
            renderer,
            wifi_status_button_rect(index),
            label,
            *primary,
        );
    }
}

/// 手动同步屏：状态大横幅（一眼可见，不堆小字）+ 三个
/// 纵向大按钮（开始同步/服务器地址/返回；token 硬编码
/// 无按钮，与固件一致）。
/// 状态与几何来自 sync-client，与固件共用；进屏不联网，
/// 「开始同步」是唯一联网入口（docs/sync-protocol.md）。
pub fn render_sync(fb: &mut Framebuffer, renderer: &TextRenderer, flow: &SyncFlow) {
    fb.clear(fb.theme.bg);
    draw_top_bar(fb, renderer, "手动同步");

    let banner = sync_status_banner_rect();
    let (bg, fg) = match flow.state() {
        SyncState::Idle => (fb.theme.surface, fb.theme.ink),
        SyncState::Running { .. } | SyncState::Done(_) => (fb.theme.accent, fb.theme.on_accent),
        SyncState::Failed { .. } => (fb.theme.banner_bg(), fb.theme.banner_fg()),
    };
    fb.fill_rounded_rect(
        banner.x as i32,
        banner.y as i32,
        banner.w as i32,
        banner.h as i32,
        reader_core::theme::radius::CARD,
        bg,
    );
    fb.stroke_rounded_rect(
        banner.x as i32,
        banner.y as i32,
        banner.w as i32,
        banner.h as i32,
        reader_core::theme::radius::CARD,
        fb.theme.border,
    );
    // 横幅文案分两行：状态标题大字 + 说明小字，避免长句挤一行。
    let (headline, detail) = match flow.state() {
        SyncState::Idle => ("未同步", "点「开始同步」联网同步书架与进度".to_string()),
        SyncState::Running { stage } => ("同步中…", format!("正在{}", stage.label())),
        SyncState::Done(summary) => (
            "同步完成",
            format!(
                "书架 {} 本 · 采用服务端进度 {} 本 · 保留本地 {} 本",
                summary.shelf.len(),
                summary.adopted.len(),
                summary.kept_local
            ),
        ),
        SyncState::Failed { stage, message } => {
            ("同步失败", format!("{}：{}", stage.label(), message))
        }
    };
    let w = renderer.text_width(headline, 24.0);
    renderer.draw_text(
        fb,
        headline,
        banner.x as f32 + (banner.w as f32 - w) / 2.0,
        banner.y as f32 + 42.0,
        24.0,
        fg,
    );
    let detail = truncate_text(renderer, &detail, 13.0, banner.w as f32 - 24.0);
    let w = renderer.text_width(&detail, 13.0);
    renderer.draw_text(
        fb,
        &detail,
        banner.x as f32 + (banner.w as f32 - w) / 2.0,
        banner.y as f32 + 72.0,
        13.0,
        fg,
    );

    let labels = ["开始同步", "服务器地址", "返回"];
    for (index, label) in labels.iter().enumerate() {
        draw_big_button(fb, renderer, sync_button_rect(index), label, index == 0);
    }
    draw_centered(
        fb,
        renderer,
        "不自动联网 · 失败不自动重试",
        468.0,
        12.0,
        fb.theme.muted,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_geometry_is_19_by_21() {
        assert_eq!(body_width(), 304.0);
        assert_eq!(body_width() / BODY_PX, 19.0); // ~19 chars/line
        assert_eq!(lines_per_page(), 21);
        // Top bar + 21 lines + bottom nav fits the 480px panel.
        assert!(
            TOP_BAR_H as f32 + LINES_PER_PAGE as f32 * LINE_H + BOTTOM_NAV_H as f32
                <= HEIGHT as f32
        );
    }

    #[test]
    fn tappable_areas_meet_minimums() {
        const { assert!(BOTTOM_NAV_H >= MIN_TAP_H) };
        const { assert!(LIST_ROW_H >= 40) };
        for key in key_rects() {
            assert!(key.h >= MIN_TAP_H, "key {:?} too short", key.action);
            assert!(key.w >= MIN_TAP_H, "key {:?} too narrow", key.action);
            assert!(key.x >= 0 && key.x + key.w <= WIDTH as i32);
            assert!(key.y + key.h <= HEIGHT as i32);
        }
    }

    #[test]
    fn hot_zones_are_left_and_right_thirds() {
        assert_eq!(HOT_ZONE_W, 106);
        assert_eq!(HOT_NEXT_X, 214);
        let mid_y = HEIGHT as i32 / 2;
        assert_eq!(tap_zone(0, mid_y), TapZone::PrevPage);
        assert_eq!(tap_zone(105, mid_y), TapZone::PrevPage);
        assert_eq!(tap_zone(106, mid_y), TapZone::Menu);
        assert_eq!(tap_zone(213, mid_y), TapZone::Menu);
        assert_eq!(tap_zone(214, mid_y), TapZone::NextPage);
        assert_eq!(tap_zone(319, mid_y), TapZone::NextPage);
        // Chrome never turns a page.
        assert_eq!(tap_zone(10, 5), TapZone::Chrome);
        assert_eq!(tap_zone(310, HEIGHT as i32 - 5), TapZone::Chrome);
    }

    #[test]
    fn catalog_keypad_is_standard_phone_layout() {
        // 3 cols x 4 rows: 1 2 3 / 4 5 6 / 7 8 9 / 取消 0 退格,
        // 0 bottom-center, then a full-width 确认跳章 bar.
        let keys = key_rects();
        let labels: Vec<&str> = keys.iter().map(|k| k.label).collect();
        assert_eq!(
            labels,
            [
                "1",
                "2",
                "3",
                "4",
                "5",
                "6",
                "7",
                "8",
                "9",
                "取消",
                "0",
                "退格",
                "确认跳章"
            ]
        );
        for row in 0..4 {
            let y = keys[row * 3].y;
            assert!(keys[row * 3..row * 3 + 3].iter().all(|k| k.y == y));
            assert!(keys[row * 3].x < keys[row * 3 + 1].x);
            assert!(keys[row * 3 + 1].x < keys[row * 3 + 2].x);
        }
        let zero = keys[10];
        assert_eq!(zero.action, KeyAction::Digit(0));
        assert_eq!(zero.x + zero.w / 2, WIDTH as i32 / 2, "0 居中");
        let confirm = keys[12];
        assert_eq!(confirm.action, KeyAction::Confirm);
        assert_eq!((confirm.x, confirm.w), (KEYPAD_X, KEYPAD_W));
        assert!(confirm.y > zero.y + zero.h);
        // Hit testing: center of "1", center of 确认跳章, gap misses.
        let one = keys[0];
        assert_eq!(
            key_at(one.x + one.w / 2, one.y + one.h / 2),
            Some(KeyAction::Digit(1))
        );
        assert_eq!(
            key_at(confirm.x + confirm.w / 2, confirm.y + confirm.h / 2),
            Some(KeyAction::Confirm)
        );
        assert_eq!(key_at(one.x + one.w + KEY_GAP / 2, one.y + one.h / 2), None);
        assert_eq!(key_at(0, 0), None);
        // Both catalog states render without panic.
        let renderer = TextRenderer::PlaceholderBoxes;
        let mut fb = Framebuffer::new(crate::fb::PAPER);
        render_catalog_list(
            &mut fb,
            &renderer,
            "山外山",
            256,
            crate::sample::CATALOG_ROWS,
            128,
        );
        assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));
        let mut fb = Framebuffer::new(crate::fb::PAPER);
        render_catalog_jump(
            &mut fb,
            &renderer,
            "山外山",
            "128",
            256,
            crate::sample::CATALOG_ROWS,
            128,
        );
        assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));
    }

    #[test]
    fn lock_keypad_is_standard_phone_layout() {
        // 3 cols x 4 rows: 1 2 3 / 4 5 6 / 7 8 9 / 清空 0 退格.
        let keys = lock_key_rects();
        let labels: Vec<&str> = keys.iter().map(|k| k.label).collect();
        assert_eq!(
            labels,
            ["1", "2", "3", "4", "5", "6", "7", "8", "9", "清空", "0", "退格"]
        );
        for (i, key) in keys.iter().enumerate() {
            assert_eq!(
                key.x,
                PIN_KEYPAD_X + (i as i32 % 3) * (PIN_KEY_W + PIN_KEY_GAP)
            );
            assert_eq!(
                key.y,
                PIN_KEYPAD_Y + (i as i32 / 3) * (PIN_KEY_H + PIN_KEY_GAP)
            );
            assert!(key.w >= MIN_TAP_H && key.h >= MIN_TAP_H);
            assert!(key.x >= 0 && key.x + key.w <= WIDTH as i32);
            assert!(key.y + key.h <= HEIGHT as i32);
        }
        assert_eq!(keys[9].action, KeyAction::Clear);
        assert_eq!(keys[10].action, KeyAction::Digit(0));
        assert_eq!(keys[11].action, KeyAction::Backspace);
        assert_eq!(
            lock_key_at(PIN_KEYPAD_X + PIN_KEY_W / 2, PIN_KEYPAD_Y + PIN_KEY_H / 2),
            Some(KeyAction::Digit(1))
        );
        // 0 sits bottom-center; gap between keys does not hit.
        let zero = keys[10];
        assert_eq!(
            lock_key_at(zero.x + zero.w / 2, zero.y + zero.h / 2),
            Some(KeyAction::Digit(0))
        );
        assert_eq!(
            lock_key_at(
                PIN_KEYPAD_X + PIN_KEY_W + PIN_KEY_GAP / 2,
                PIN_KEYPAD_Y + PIN_KEY_H / 2
            ),
            None
        );
        // PIN dots sit between the status bar and the keypad.
        const { assert!(PIN_DOTS_Y - PIN_DOT_D / 2 > TOP_BAR_H) };
        const { assert!(PIN_DOTS_Y + PIN_DOT_D / 2 < PIN_KEYPAD_Y) };
    }

    #[test]
    fn cooldown_ladder_escalates_and_caps() {
        // First two wrong entries: shake + clear only, no lockout.
        assert_eq!(cooldown_secs(0), 0);
        assert_eq!(cooldown_secs(1), 0);
        assert_eq!(cooldown_secs(2), 0);
        // From the 3rd: 1min -> 5min -> 10min cap.
        assert_eq!(cooldown_secs(3), 60);
        assert_eq!(cooldown_secs(4), 300);
        assert_eq!(cooldown_secs(5), 600);
        assert_eq!(cooldown_secs(99), 600);
    }

    #[test]
    fn wifi_and_keyboard_geometry_from_reader_core_meets_minimums() {
        // 几何单一出处在 reader-core：键盘半屏约束键高 36、
        // 键盘区 <=240、列表行高 >=40，sim 与固件共用同一套数。
        assert!(keyboard_area().h <= 240, "键盘区不得超过半屏");
        let input = TextInput::password("");
        for page in [
            KeyboardPage::Letters,
            KeyboardPage::Symbols,
            KeyboardPage::MoreSymbols,
        ] {
            let mut input = input.clone();
            match page {
                KeyboardPage::Letters => {}
                KeyboardPage::Symbols => {
                    input.press(reader_core::keyboard::TextKey::ToggleSymbols);
                }
                KeyboardPage::MoreSymbols => {
                    input.press(reader_core::keyboard::TextKey::ToggleSymbols);
                    input.press(reader_core::keyboard::TextKey::ToggleMoreSymbols);
                }
            }
            for key in input.layout(keyboard_area()) {
                assert!(
                    key.rect.h >= reader_core::keyboard::KEY_HEIGHT_PX,
                    "{} 键太矮",
                    key.label
                );
                assert!(key.rect.right() <= WIDTH as u16);
                assert!(key.rect.bottom() <= HEIGHT as u16);
            }
        }
        for visible in 0..WIFI_VISIBLE_ROWS {
            assert!(wifi_row_rect(visible).h >= MIN_TAP_H as u16);
        }
        assert!(wifi_scan_button_rect().h >= MIN_TAP_H as u16);
    }

    #[test]
    fn wifi_and_keyboard_screens_render_without_panic() {
        // 用占位字体渲染各状态：不 panic 且确实画了内容
        // （有非纸面像素），离屏 PNG 自查的最低保障。
        let renderer = TextRenderer::PlaceholderBoxes;
        let mut fb = Framebuffer::new(crate::fb::PAPER);
        let flow = crate::sample::wifi_flow_list();
        render_wifi_list(&mut fb, &renderer, &flow);
        assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));

        let mut fb = Framebuffer::new(crate::fb::PAPER);
        render_wifi_list(&mut fb, &renderer, &crate::sample::wifi_flow_scanning());
        assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));

        for flow in [
            crate::sample::wifi_flow_connecting(),
            crate::sample::wifi_flow_connected(),
            crate::sample::wifi_flow_failed(),
        ] {
            let mut fb = Framebuffer::new(crate::fb::PAPER);
            render_wifi_status(&mut fb, &renderer, &flow);
            assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));
        }

        let input = crate::sample::wifi_flow_password()
            .keyboard()
            .expect("password flow has keyboard")
            .clone();
        let mut fb = Framebuffer::new(crate::fb::PAPER);
        render_keyboard_screen(
            &mut fb,
            &renderer,
            "Wi-Fi 密码",
            "网络：Maicy-Home",
            "输入密码",
            &input,
            None,
        );
        assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));
    }

    #[test]
    fn sync_screen_geometry_and_states_render() {
        // 几何单一出处在 sync-client：横幅与大按钮达下限、
        // 不出屏；四种状态都真实渲染不 panic。
        assert!(sync_status_banner_rect().h >= MIN_TAP_H as u16);
        for index in 0..sync_client::SYNC_BUTTON_COUNT {
            let rect = sync_button_rect(index);
            assert!(rect.h >= MIN_TAP_H as u16, "sync button {index} too short");
            assert!(rect.bottom() <= HEIGHT as u16);
        }
        let renderer = TextRenderer::PlaceholderBoxes;
        for flow in [
            crate::sample::sync_flow_idle(),
            crate::sample::sync_flow_running(),
            crate::sample::sync_flow_done(),
            crate::sample::sync_flow_failed(),
        ] {
            let mut fb = Framebuffer::new(crate::fb::PAPER);
            render_sync(&mut fb, &renderer, &flow);
            assert!(fb.pixels.iter().any(|&px| px != fb.theme.bg));
        }
    }

    #[test]
    fn truncate_and_tail_keep_text_inside_box() {
        let renderer = TextRenderer::PlaceholderBoxes;
        // 占位字体 ASCII 宽 = 0.55*px，16px 时每字 8.8px。
        let truncated = truncate_text(&renderer, "abcdefghijklmnopqrstuvwxyz", 16.0, 88.0);
        assert!(renderer.text_width(&truncated, 16.0) <= 88.0);
        assert!(truncated.ends_with('…'));
        let tail = tail_text(&renderer, "abcdefghijklmnopqrstuvwxyz", 16.0, 88.0);
        assert!(renderer.text_width(&tail, 16.0) <= 88.0);
        assert!(tail.ends_with('z'), "输入框显示尾部：{tail}");
        assert_eq!(truncate_text(&renderer, "abc", 16.0, 88.0), "abc");
        assert_eq!(tail_text(&renderer, "abc", 16.0, 88.0), "abc");
    }

    #[test]
    fn home_tiles_fit_small_ui() {
        // Spec: every tile 140x140 (≈21.4mm), 14px margins, 12px gaps.
        const { assert!(TILE_SIZE >= 96) };
        const { assert!(TILE_GAP >= 12) };
        for (x, y, w, h) in app_tile_rects() {
            assert_eq!((w, h), (TILE_SIZE, TILE_SIZE));
            assert!(x >= 0 && x + w <= WIDTH as i32);
            assert!(y > TOP_BAR_H && y + h < HEIGHT as i32);
        }
        // First tile is 电子书 and enabled; the rest are placeholders.
        assert_eq!(HOME_APPS[0].name, "电子书");
        assert!(HOME_APPS[0].enabled);
        assert!(HOME_APPS[1..]
            .iter()
            .all(|a| !a.enabled && a.sub == "敬请期待"));
        // Hit testing: tile centers hit, the gap between tiles misses.
        for (i, (x, y, w, h)) in app_tile_rects().iter().enumerate() {
            assert_eq!(app_at(x + w / 2, y + h / 2), Some(i));
        }
        assert_eq!(
            app_at(
                TILE_GRID_X + TILE_SIZE + TILE_GAP / 2,
                TILE_GRID_Y + TILE_SIZE / 2
            ),
            None
        );
        assert_eq!(app_at(0, 0), None);
    }
}
