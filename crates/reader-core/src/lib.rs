//! `reader-core` — pure-logic core for the JC3248W535C (ESP32-S3, 3.5"
//! 320×480) self-built Fanqie novel reader.
//!
//! Everything in this crate is local, deterministic logic with no hardware
//! and no network access:
//!
//! - [`dirty`] — ST77922 窗口局部刷新的脏矩形纯逻辑
//!   （x 4 对齐/合并塌缩/前后帧 diff，docs/st77922-port.md）。
//! - [`battery`] — 电量估计（无电量计）：充满校准后按状态
//!   时长 × 电流参数累计放电量估算百分比，UI 标注「估」。
//! - [`layout`] — Chinese text pagination (full/half width, kinsoku
//!   line-break rules, paragraph indent) for a 16px font on 320×480.
//! - [`book`] — TXT chapter detection (hand-written matching, no regex).
//! - [`bookmark`] — book id + char offset packed into a single `u64`
//!   (one NVS key, atomic update; see scheme doc §5.4).
//! - [`state`] — reading / light-sleep / deep-sleep / menu state machine
//!   (scheme doc §5.3). It only emits [`state::Action`]s; the firmware
//!   layer executes them against real hardware.
//! - [`num_input`] — number-only input method for quick chapter jump
//!   from the table of contents, plus the shared 3×4 keypad geometry
//!   (big touch targets) for sim/firmware drawing.
//! - [`font`] — `FQF1` bitmap-font blob reader (16/20/24px tiers,
//!   GB2312 subset; binary-search index, `□` fallback + counting).
//! - [`glyph`] — missing-glyph fallback: characters the bitmap font
//!   cannot draw become `□` (or are skipped) and are counted.
//! - [`encoding`] — TXT decoding seam: BOM handling, fault-tolerant
//!   UTF-8 cleaning, and the [`encoding::GbkDecoder`] trait the caller
//!   implements (the GBK table itself stays out of this crate).
//! - [`pin`] — lock-screen 4-digit PIN: auto-submit keypad entry,
//!   hash-only storage (deliberately not cryptographic), iPhone-style
//!   escalating cool-down lockout (3rd failure → 1 min, 4th → 5 min,
//!   5th+ → 10 min cap) that persists across reboots, and the
//!   settings set/change/clear flow. Default is *no PIN*: the lock
//!   screen is skipped until the user sets one.
//! - [`nav`] — app registry （电子书 + three placeholder slots),
//!   home-screen 2×2 grid geometry, and the Lock → Home →
//!   Ebook/Placeholder navigation state machine.
//! - [`settings`] — device settings packed into one `u64` (PIN
//!   enabled, deep-sleep [`settings::WakeTarget`], backlight/font
//!   levels, Wi-Fi scan timeout, …) with reserved bits for future
//!   options.
//! - [`keyboard`] — English full keyboard （大小写 Shift 单次/Caps
//!   锁定、数字排常驻、常用/更多符号页、密码掩码切换） shared by
//!   Wi-Fi password and sync-server address entry, with the shared
//!   key geometry for sim/firmware drawing.
//! - [`wifi`] — Wi-Fi connection flow （手动扫描、扫完关射频、
//!   选 SSID、输密码、连接中/成功/失败重试） as pure logic that
//!   emits actions for the firmware radio layer.
//! - [`redraw`] — 非阅读屏重绘签名门控（内容签名不变跳过
//!   整屏重绘，静态屏零 fill/diff/flush 省电）。
//! - [`screen_guard`] — 防烧屏熄屏保护状态机（无操作渐暗→
//!   熄屏、唤醒吞点按、下载/同步中不熄屏；档位在
//!   [`settings::ScreenTimeout`]，默认 5 分钟）。
//! - [`reading`] — local-chapter reading session: title/body
//!   split, pagination, page turns crossing chapter boundaries
//!   (the caller loads chapter text; this crate does no I/O),
//!   and the finished-local download prompt （本地读完、远端
//!   还有时提醒再下100章/强制下载全部，不自动联网）。
//! - [`shelf`] — local bookshelf model （本地书架）: downloaded vs
//!   remote chapter counts, pure update planning (pending chapter
//!   range per book), and the hand-written `FQSHELF/1` TF index
//!   file format with bad-line tolerance.
//!
//! Network sync against the self-hosted `fanqie-api-collection` service is
//! deliberately *not* in this crate.
//!
//! # `no_std`
//!
//! The crate is `#![no_std]` + `alloc` unconditionally. The default `std`
//! feature exists only as a host-testing convenience and enables nothing in
//! the core logic, so the firmware can depend on this crate with
//! `default-features = false`.
//!
//! All code here is original; no external code was borrowed.

#![no_std]

extern crate alloc;

#[cfg(feature = "std")]
extern crate std;

pub mod app;
pub mod battery;
pub mod book;
pub mod bookmark;
pub mod dirty;
pub mod encoding;
pub mod font;
pub mod glyph;
pub mod keyboard;
pub mod layout;
pub mod local_import;
pub mod nav;
pub mod num_input;
pub mod perf;
pub mod pin;
pub mod pinyin;
pub mod reading;
pub mod redraw;
pub mod screen_guard;
pub mod settings;
pub mod shape;
pub mod shelf;
pub mod state;
pub mod theme;
pub mod touch_filter;
pub mod touch_gesture;
pub mod ui_geo;
pub mod upload;
pub mod wifi;

pub use app::{AppEvent, AppState, DirectoryOrigin, KbReturn, Screen as AppScreen};
pub use battery::{BatteryEstimate, PowerState};
pub use book::{parse_book, Book, Chapter};
pub use bookmark::{Bookmark, ShelfBookmark};
pub use encoding::{
    decode_txt, DecodedTxt, EncodingHint, GbkDecoder, NoGbkDecoder, TranscodeError,
};
pub use font::{BitmapFont, FontError, Glyph, MissingGlyphCounter};
pub use glyph::{apply_missing_glyph_fallback, FallbackResult, GlyphSet, MissingGlyphPolicy};
pub use keyboard::{
    input_box_rect, input_error_rect, input_hint_rect, input_label_rect, keyboard_area,
    keyboard_key_at, keyboard_min_height, layout_keyboard, reveal_button_rect, KeyKind,
    KeyboardKeyRect, KeyboardPage, ShiftState, TextInput, TextInputConfig, TextInputOutcome,
    TextInvalidReason, TextKey,
};
pub use layout::{paginate, LayoutConfig, Line, Page};
pub use nav::{
    app_at, app_entry, layout_app_grid, AppEntry, AppId, IconId, Nav, NavConfig, NavEvent,
    NavOutcome, Screen, APPS,
};
pub use num_input::{layout_keypad, Key, KeypadLayout, NumInput, NumInputOutcome, Rect};
pub use perf::{PerfMeter, PerfSample};
pub use pin::{
    LockoutState, PinCredential, PinGate, PinOutcome, PinSetup, PinSetupOutcome, PinSetupStage,
};
pub use pinyin::{
    lookup_candidates, PinyinCandidate, PinyinConfig, PinyinIme, PinyinLookup, PINYIN_CHAR_COUNT,
    PINYIN_ENTRY_COUNT, PINYIN_SYLLABLE_COUNT,
};
pub use reading::{
    reading_layout, reading_layout_for_tier, split_chapter_text, DownloadChoice, DownloadPrompt,
    PageTurn, ReadingSession, Resume, READING_FOOTER_BASELINE_PX, READING_LAST_BASELINE_MAX_PX,
};
pub use redraw::{FrameSignature, RedrawGate, SignatureBuilder};
pub use screen_guard::{ScreenGuard, ScreenPhase, DIM_LEAD_MS};
pub use settings::{
    next_wifi_scan_timeout_secs, normalize_wifi_scan_timeout_secs, prev_wifi_scan_timeout_secs,
    FontSize, ScreenTimeout, Settings, WakeTarget, FONT_SIZE_TIERS_PX,
};
pub use shelf::{
    plan_update, LocalBook, Shelf, ShelfAdd, ShelfParse, UpdatePlan, SHELF_INDEX_HEADER,
};
pub use state::{Action, Event, ReadingState, State, StateConfig};
pub use theme::Theme;
pub use touch_filter::{SampleGate, TapFilter, TouchEvent, TouchSample};
pub use touch_gesture::{Gesture, GestureRecognizer, SwipeDir, TouchPoint};
pub use upload::{UploadEvent, UploadReceiver};
pub use wifi::{
    server_address_keyboard, validate_password, validate_server_address, wifi_back_button_rect,
    wifi_row_at, wifi_row_rect, wifi_scan_button_rect, wifi_server_button_rect,
    wifi_status_button_rect, PasswordError, ServerAddressError, WifiAction, WifiCredentials,
    WifiFailReason, WifiFlow, WifiNetwork, WifiSecurity, WifiState,
};
