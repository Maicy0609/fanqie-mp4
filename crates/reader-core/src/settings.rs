//! Device settings packed into a single `u64` (one NVS key), plus
//! the deep-sleep wake-target policy.
//!
//! Pure logic only: the firmware reads/writes the packed value and
//! applies backlight/font levels to hardware. No external code was
//! borrowed.
//!
//! # Defaults
//!
//! [`Settings::default`] is the out-of-box policy: **no PIN**
//! (`pin_enabled = false`, lock screen skipped — see
//! [`crate::pin`]), deep-sleep wake returns to the reader
//! ([`WakeTarget::Reader`]), mid backlight, default font size, and
//! Back on the home screen does not lock. Raw `0` (missing NVS key)
//! unpacks to `None` and the firmware falls back to the default —
//! same convention as the bookmark.
//!
//! # Bit layout (version 1)
//!
//! ```text
//!  63        60 59 58 57 56        53 52        49 48      41 40     0
//! ┌────────────┬──┬──┬──┬────────────┬────────────┬──────────┬────────┐
//! │ version(4) │PIN│WK│HL│ backlight  │ font size  │ Wi-Fi    │reserved│
//! │            │EN │  │  │  level (4) │  level (4) │ scan (8) │  (41)  │
//! └────────────┴──┴──┴──┴────────────┴────────────┴──────────┴────────┘
//! ```
//!
//! - **version** (63..=60): currently 1; `0` never produced, so raw
//!   `0` = "no settings stored".
//! - **PIN** (59): `pin_enabled`. Mirrors the presence of a
//!   [`crate::pin::PinCredential`] in NVS; the credential is the
//!   source of truth at boot (lock only if this bit is set *and* a
//!   credential unpacks — if the credential is missing/corrupt, the
//!   firmware treats the PIN as unset and clears the bit rather than
//!   locking the user out forever).
//! - **WK** (58): wake target, 0 = [`WakeTarget::Reader`],
//!   1 = [`WakeTarget::LockScreen`].
//! - **HL** (57): `home_back_locks` — Back on the home screen goes
//!   to the lock screen (only meaningful with a PIN set).
//! - **backlight level** (56..=53): `0..=`[`MAX_BACKLIGHT_LEVEL`],
//!   see [`Settings::backlight_percent`].
//! - **font size level** (52..=49): legacy 14/16/18/20px level,
//!   kept as an approximation for old firmware (see below).
//! - **font tier** (39 + 38..=37): bit 39 marks the three-tier
//!   [`FontSize`] (16/20/24px, the TF font tiers) as present and
//!   bits 38..=37 hold its index. Carved out of the reserved
//!   bits like the scan timeout, so no version bump: values
//!   packed before tiers existed have bit 39 = 0 and unpack by
//!   mapping the legacy level (14/16px → 16px tier, 18/20px →
//!   20px tier — 18px rounds up, preserving "larger than
//!   default" intent). New packs also write the legacy level
//!   (16px → 1, 20/24px → 3) so downgrading firmware lands on
//!   the closest size it knows instead of the default.
//! - **Wi-Fi scan timeout** (48..=41): single-scan time cap in
//!   seconds, see [`Settings::wifi_scan_timeout_secs`]. This field
//!   was carved out of the reserved bits, so values packed before it
//!   existed carry `0` here and unpack as the default (30s) — old
//!   NVS data keeps working without a version bump.
//! - **screen timeout** (36 + 35..=33): bit 36 marks the
//!   anti-burn-in [`ScreenTimeout`] tier as present and bits
//!   35..=33 hold its index (carved out of the reserved bits
//!   like the font tier; old data has bit 36 = 0 and unpacks
//!   as the default 5 minutes).
//! - **perf overlay hide** (32): bit 32 set = FPS/CPU overlay
//!   hidden. Inverted so old data (0) defaults to shown.
//! - **reserved** (31..=0): written as 0, ignored on unpack, for
//!   future settings within version 1; bit 40 is `dark_mode`
//!   (carved out the same way, old data = light).
//!
//! Levels are *clamped* to their maxima on pack and unpack rather
//! than rejected: settings are preferences, and a newer firmware's
//! extra level must not make older firmware throw away the whole
//! value (including `pin_enabled`). This differs from the bookmark,
//! where truncation would corrupt a position and is refused.

/// Highest backlight level (levels are `0..=MAX`, 5 steps).
pub const MAX_BACKLIGHT_LEVEL: u8 = 4;
/// Backlight percent per level, index = level. Level 0 is the 5%
/// floor the scheme uses for light sleep, not fully off.
pub const BACKLIGHT_PERCENTS: [u8; MAX_BACKLIGHT_LEVEL as usize + 1] = [5, 15, 35, 65, 100];
/// Default backlight level (35%).
pub const DEFAULT_BACKLIGHT_LEVEL: u8 = 2;

/// 阅读字号三档像素值，index = [`FontSize`] 档位序。与 TF
/// 字库三档（`font/font{16,20,24}.bin`，4bpp）一一对应；
/// 16px 另有内置 1bpp 兜底字库，无 TF 也能真显示。
pub const FONT_SIZE_TIERS_PX: [u16; 3] = [16, 20, 24];

/// 阅读字号档位（设置页三段直选、点标题循环）。档位是用户
/// 偏好、持久化在 settings 打包里（见模块头 font tier 位）；
/// 实际显示像素由 [`FontSize::effective_px`] 按 TF 字库
/// 是否齐备决定——20/24 档缺 TF 字库时回退 16px 显示并
/// 上屏提示，档位本身保留，插卡重启即恢复真字号。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FontSize {
    /// 16px（默认）：内置兜底字库可显示，无 TF 不降级。
    #[default]
    Px16,
    /// 20px：需 TF `font/font20.bin`。
    Px20,
    /// 24px：需 TF `font/font24.bin`。
    Px24,
}

impl FontSize {
    /// 三档（设置页分段顺序）。
    pub const ALL: [FontSize; 3] = [FontSize::Px16, FontSize::Px20, FontSize::Px24];

    /// 档位像素值（16/20/24）。
    pub fn px(self) -> u16 {
        FONT_SIZE_TIERS_PX[self.index()]
    }

    /// 档位序 0/1/2（打包 bits 38..=37 的值）。
    pub fn index(self) -> usize {
        match self {
            FontSize::Px16 => 0,
            FontSize::Px20 => 1,
            FontSize::Px24 => 2,
        }
    }

    /// 由档位序还原；越界钳到最大档（新固件的额外档位在
    /// 旧固件上降级为最大档，不丢整包设置，模块头口径）。
    pub fn from_index(index: usize) -> Self {
        Self::ALL[index.min(Self::ALL.len() - 1)]
    }

    /// 设置页点标题循环：16 → 20 → 24 → 16。
    pub fn next(self) -> Self {
        Self::from_index((self.index() + 1) % Self::ALL.len())
    }

    /// 该档需要的 TF 字库文件名（降级提示上屏用）。
    pub fn tf_file_name(self) -> &'static str {
        match self {
            FontSize::Px16 => "font16.bin",
            FontSize::Px20 => "font20.bin",
            FontSize::Px24 => "font24.bin",
        }
    }

    /// 是否降级显示：16px 有内置兜底恒不降级；20/24px
    /// 缺对应 TF 字库档（无卡/文件缺失/损坏）时降级。
    pub fn is_degraded(self, has_tf_tier: bool) -> bool {
        self != FontSize::Px16 && !has_tf_tier
    }

    /// 实际显示/分页像素：不降级为档位值，降级回退 16px
    /// （不把 16px 字形放大冒充大字号——放大糊且分页与
    /// 提示口径不一致；回退后分页、字形、提示三者一致）。
    pub fn effective_px(self, has_tf_tier: bool) -> u16 {
        if self.is_degraded(has_tf_tier) {
            FontSize::Px16.px()
        } else {
            self.px()
        }
    }

    /// 旧打包 legacy level（14/16/18/20px）→ 档位映射，
    /// 旧 NVS 数据迁移用（见模块头）。
    fn from_legacy_level(level: u8) -> Self {
        match level {
            0 | 1 => FontSize::Px16,
            _ => FontSize::Px20,
        }
    }

    /// 档位 → legacy level 近似值，新打包顺带写入，降级
    /// 旧固件时落到它认识的最近字号。
    fn legacy_level(self) -> u8 {
        match self {
            FontSize::Px16 => 1,
            FontSize::Px20 | FontSize::Px24 => 3,
        }
    }
}

/// Wi-Fi 单次扫描时长上限默认值（秒）。扫描开着射频最耗电，
/// 默认 30 秒足够扫完一轮信道，又不至于忘记关时一直烧电；
/// 用户可在设置里改（见 [`WIFI_SCAN_TIMEOUT_OPTIONS_SECS`]）。
pub const DEFAULT_WIFI_SCAN_TIMEOUT_SECS: u16 = 30;
/// 扫描时长下限（秒）：太短扫不全信道，列表会漏网络。
pub const MIN_WIFI_SCAN_TIMEOUT_SECS: u16 = 5;
/// 扫描时长上限（秒）：再长没有收益，只多耗电。
pub const MAX_WIFI_SCAN_TIMEOUT_SECS: u16 = 120;
/// 设置页里扫描时长的可选档位（秒），步进按钮在档位间移动，
/// 避免用户逐秒调一个本来就不需要精确的值。
pub const WIFI_SCAN_TIMEOUT_OPTIONS_SECS: [u16; 7] = [10, 15, 30, 45, 60, 90, 120];

/// 把任意扫描时长归一到合法范围：`0` 表示旧数据/未设置，
/// 回退默认 30 秒；其余钳制到 5..=120 秒。
pub fn normalize_wifi_scan_timeout_secs(secs: u16) -> u16 {
    if secs == 0 {
        DEFAULT_WIFI_SCAN_TIMEOUT_SECS
    } else {
        secs.clamp(MIN_WIFI_SCAN_TIMEOUT_SECS, MAX_WIFI_SCAN_TIMEOUT_SECS)
    }
}

/// 设置页步进：下一个更大的扫描时长档位（已在最大档则停住）。
/// 当前值不在档位表里时跳到比它大的第一档。
pub fn next_wifi_scan_timeout_secs(current: u16) -> u16 {
    let current = normalize_wifi_scan_timeout_secs(current);
    WIFI_SCAN_TIMEOUT_OPTIONS_SECS
        .iter()
        .copied()
        .find(|&option| option > current)
        .unwrap_or(MAX_WIFI_SCAN_TIMEOUT_SECS)
}

/// 设置页步进：下一个更小的扫描时长档位（已在最小档则停住）。
pub fn prev_wifi_scan_timeout_secs(current: u16) -> u16 {
    let current = normalize_wifi_scan_timeout_secs(current);
    WIFI_SCAN_TIMEOUT_OPTIONS_SECS
        .iter()
        .rev()
        .copied()
        .find(|&option| option < current)
        .unwrap_or(WIFI_SCAN_TIMEOUT_OPTIONS_SECS[0])
}

/// 防烧屏熄屏超时档位（设置页整行点按循环，机制见
/// [`crate::screen_guard`]）。默认 5 分钟：阅读一页停留
/// 通常远短于此，忘关屏时也不会整夜亮着静态画面。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ScreenTimeout {
    /// 1 分钟。
    Min1,
    /// 3 分钟。
    Min3,
    /// 5 分钟（默认）。
    #[default]
    Min5,
    /// 10 分钟。
    Min10,
    /// 关：永不渐暗/熄屏（用户明确不要保护时）。
    Off,
}

impl ScreenTimeout {
    /// 五档（设置页循环顺序）。
    pub const ALL: [ScreenTimeout; 5] = [
        ScreenTimeout::Min1,
        ScreenTimeout::Min3,
        ScreenTimeout::Min5,
        ScreenTimeout::Min10,
        ScreenTimeout::Off,
    ];

    /// 无操作超时毫秒；`Off` 为 None（永不熄屏）。
    pub fn duration_ms(self) -> Option<u64> {
        match self {
            ScreenTimeout::Min1 => Some(60_000),
            ScreenTimeout::Min3 => Some(180_000),
            ScreenTimeout::Min5 => Some(300_000),
            ScreenTimeout::Min10 => Some(600_000),
            ScreenTimeout::Off => None,
        }
    }

    /// 设置页副标题文案。
    pub fn label(self) -> &'static str {
        match self {
            ScreenTimeout::Min1 => "1 分钟无操作熄屏（点按切换）",
            ScreenTimeout::Min3 => "3 分钟无操作熄屏（点按切换）",
            ScreenTimeout::Min5 => "5 分钟无操作熄屏（点按切换）",
            ScreenTimeout::Min10 => "10 分钟无操作熄屏（点按切换）",
            ScreenTimeout::Off => "关（不熄屏，点按切换）",
        }
    }

    /// 档位序 0..=4（打包 bits 35..=33 的值）。
    pub fn index(self) -> usize {
        match self {
            ScreenTimeout::Min1 => 0,
            ScreenTimeout::Min3 => 1,
            ScreenTimeout::Min5 => 2,
            ScreenTimeout::Min10 => 3,
            ScreenTimeout::Off => 4,
        }
    }

    /// 由档位序还原；越界钳到最后一档（新固件的额外档位
    /// 在旧固件上降级，不丢整包设置，模块头口径）。
    pub fn from_index(index: usize) -> Self {
        Self::ALL[index.min(Self::ALL.len() - 1)]
    }

    /// 设置页点按循环：1 → 3 → 5 → 10 分钟 → 关 → 1。
    pub fn next(self) -> Self {
        Self::from_index((self.index() + 1) % Self::ALL.len())
    }
}

/// Where deep-sleep wake lands.
///
/// Relation to [`crate::state`]: the reading state machine owns
/// *when* to sleep and emits `EnterDeepSleep` / wake actions
/// (reinitialise display, refresh, backlight on). It does not decide
/// *which screen* wake shows — that is navigation policy, decided
/// here and applied by [`crate::nav::Nav::wake_from_deep_sleep`].
/// The firmware flow is: state machine says "wake up and redraw",
/// nav says "redraw the reader / the lock screen / home". While the
/// lock screen is up after wake, the firmware must not feed
/// page-turn events into the reading state machine until unlock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WakeTarget {
    /// Straight back to the reading page (default). Note this skips
    /// the PIN even when one is set — deep sleep is the idle state
    /// of a book in progress, and re-entering the PIN after every
    /// 30 s idle would make reading miserable. Users who want the
    /// PIN after idle choose [`WakeTarget::LockScreen`].
    #[default]
    Reader,
    /// Wake to the lock screen (PIN required if set; with no PIN
    /// set this lands on the home screen instead — there is nothing
    /// to unlock).
    LockScreen,
}

/// All persisted device settings. See module docs for the packing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Settings {
    /// Lock screen active (a PIN credential is stored). Default
    /// `false`: no PIN, boot straight to home.
    pub pin_enabled: bool,
    /// Deep-sleep wake destination. Default [`WakeTarget::Reader`].
    pub wake_target: WakeTarget,
    /// Back on the home screen locks the device. Default `false`.
    pub home_back_locks: bool,
    /// `0..=`[`MAX_BACKLIGHT_LEVEL`], clamped on pack/unpack.
    pub backlight_level: u8,
    /// 阅读字号档位（16/20/24px），默认 16px。打包见模块头
    /// font tier 位；旧数据由 legacy level 映射迁移。
    pub font_size: FontSize,
    /// Wi-Fi 单次扫描时长上限（秒），默认 30，归一规则见
    /// [`normalize_wifi_scan_timeout_secs`]。只在用户手动点
    /// 「扫描」时生效一次，不自动扫描（省电，见 `wifi` 模块）。
    pub wifi_scan_timeout_secs: u16,
    /// 深色模式（bit 40，reserved 区划出）。默认 `false` 浅色
    /// 米白；旧 NVS 数据此位为 0，解包即浅色，无需升版本。
    /// 配色 token 见 [`crate::theme`]。
    pub dark_mode: bool,
    /// 防烧屏熄屏超时档位（bits 36 + 35..=33），默认
    /// 5 分钟；旧数据存在位为 0，解包回退默认。机制见
    /// [`crate::screen_guard`]。
    pub screen_timeout: ScreenTimeout,
    /// FPS/CPU 性能 overlay（右下角小字，默认开）。
    /// 打包 bit 32 为隐藏位取反，旧数据解包为开。
    pub perf_overlay: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pin_enabled: false,
            wake_target: WakeTarget::default(),
            home_back_locks: false,
            backlight_level: DEFAULT_BACKLIGHT_LEVEL,
            font_size: FontSize::default(),
            wifi_scan_timeout_secs: DEFAULT_WIFI_SCAN_TIMEOUT_SECS,
            dark_mode: false,
            screen_timeout: ScreenTimeout::default(),
            perf_overlay: true,
        }
    }
}

impl Settings {
    /// Current packing version, bits 63..=60.
    pub const VERSION: u64 = 1;

    /// Copy with levels clamped into range.
    pub fn normalized(&self) -> Self {
        Self {
            backlight_level: self.backlight_level.min(MAX_BACKLIGHT_LEVEL),
            wifi_scan_timeout_secs: normalize_wifi_scan_timeout_secs(self.wifi_scan_timeout_secs),
            ..*self
        }
    }

    /// Backlight percent for the current level (clamped).
    pub fn backlight_percent(&self) -> u8 {
        BACKLIGHT_PERCENTS[usize::from(self.backlight_level.min(MAX_BACKLIGHT_LEVEL))]
    }

    /// 档位像素值（16/20/24）。实际显示像素还要过 TF
    /// 字库降级判定，见 [`FontSize::effective_px`]。
    pub fn font_px(&self) -> u16 {
        self.font_size.px()
    }

    /// Pack into one `u64` for a single NVS key. Levels are clamped
    /// (module docs); the result is never `0`.
    pub fn pack(&self) -> u64 {
        let s = self.normalized();
        (Self::VERSION << 60)
            | (u64::from(s.pin_enabled) << 59)
            | (u64::from(s.wake_target == WakeTarget::LockScreen) << 58)
            | (u64::from(s.home_back_locks) << 57)
            | (u64::from(s.backlight_level) << 53)
            // legacy level 近似值：降级旧固件落最近字号。
            | (u64::from(s.font_size.legacy_level()) << 49)
            | (u64::from(s.wifi_scan_timeout_secs) << 41)
            | (u64::from(s.dark_mode) << 40)
            // font tier 存在位 + 档位序（模块头）。
            | (1u64 << 39)
            | ((s.font_size.index() as u64) << 37)
            // screen timeout 存在位 + 档位序（模块头）。
            | (1u64 << 36)
            | ((s.screen_timeout.index() as u64) << 33)
            // perf overlay 隐藏位取反：旧数据 0 = 显示（默认开）。
            | (u64::from(!s.perf_overlay) << 32)
    }

    /// Unpack a raw NVS value. `None` for `0` (nothing stored) and
    /// unknown versions — the firmware then uses
    /// [`Settings::default`]. Reserved bits are ignored and levels
    /// clamped, so a value written by newer firmware degrades
    /// gracefully instead of being discarded wholesale.
    pub fn unpack(raw: u64) -> Option<Self> {
        if raw >> 60 != Self::VERSION {
            return None;
        }
        Some(
            Self {
                pin_enabled: raw & (1 << 59) != 0,
                wake_target: if raw & (1 << 58) != 0 {
                    WakeTarget::LockScreen
                } else {
                    WakeTarget::Reader
                },
                home_back_locks: raw & (1 << 57) != 0,
                backlight_level: ((raw >> 53) & 0xF) as u8,
                // bit 39 有值读三档档位；旧数据此位为 0，
                // 由 legacy level 映射迁移（模块头）。
                font_size: if raw & (1 << 39) != 0 {
                    FontSize::from_index(((raw >> 37) & 0x3) as usize)
                } else {
                    FontSize::from_legacy_level(((raw >> 49) & 0xF) as u8)
                },
                // 旧数据此段为 0，normalized 会回退默认 30 秒。
                wifi_scan_timeout_secs: ((raw >> 41) & 0xFF) as u16,
                dark_mode: raw & (1 << 40) != 0,
                // bit 36 有值读档位；旧数据此位为 0，回退默认 5 分钟。
                screen_timeout: if raw & (1 << 36) != 0 {
                    ScreenTimeout::from_index(((raw >> 33) & 0x7) as usize)
                } else {
                    ScreenTimeout::default()
                },
                perf_overlay: raw & (1 << 32) == 0,
            }
            .normalized(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_no_pin_wake_to_reader() {
        let s = Settings::default();
        assert!(!s.pin_enabled, "default: no PIN, lock screen skipped");
        assert_eq!(s.wake_target, WakeTarget::Reader);
        assert!(!s.home_back_locks);
        assert_eq!(s.backlight_percent(), 35);
        assert_eq!(s.font_px(), 16);
        assert_ne!(s.pack(), 0);
        assert_eq!(Settings::unpack(s.pack()), Some(s));
    }

    #[test]
    fn round_trip_all_flag_combinations_and_levels() {
        for pin_enabled in [false, true] {
            for wake_target in [WakeTarget::Reader, WakeTarget::LockScreen] {
                for home_back_locks in [false, true] {
                    for backlight_level in 0..=MAX_BACKLIGHT_LEVEL {
                        for font_size in FontSize::ALL {
                            let s = Settings {
                                pin_enabled,
                                wake_target,
                                home_back_locks,
                                backlight_level,
                                font_size,
                                wifi_scan_timeout_secs: DEFAULT_WIFI_SCAN_TIMEOUT_SECS,
                                dark_mode: false,
                                screen_timeout: ScreenTimeout::default(),
                                perf_overlay: true,
                            };
                            assert_eq!(Settings::unpack(s.pack()), Some(s), "{s:?}");
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn bit_layout() {
        let s = Settings {
            pin_enabled: true,
            wake_target: WakeTarget::LockScreen,
            home_back_locks: true,
            backlight_level: 4,
            font_size: FontSize::Px24,
            wifi_scan_timeout_secs: 45,
            dark_mode: true,
            screen_timeout: ScreenTimeout::Min10,
            perf_overlay: true,
        };
        let raw = s.pack();
        assert_eq!(raw >> 60, 1, "version");
        assert_ne!(raw & (1 << 59), 0, "pin_enabled");
        assert_ne!(raw & (1 << 58), 0, "wake=LockScreen");
        assert_ne!(raw & (1 << 57), 0, "home_back_locks");
        assert_eq!((raw >> 53) & 0xF, 4, "backlight level");
        assert_eq!((raw >> 49) & 0xF, 3, "legacy font level approx");
        assert_ne!(raw & (1 << 39), 0, "font tier present");
        assert_eq!((raw >> 37) & 0x3, 2, "font tier index 24px");
        assert_eq!((raw >> 41) & 0xFF, 45, "wifi scan timeout");
        assert_ne!(raw & (1 << 40), 0, "dark_mode");
        assert_ne!(raw & (1 << 36), 0, "screen timeout present");
        assert_eq!((raw >> 33) & 0x7, 3, "screen timeout index 10min");
        assert_eq!(raw & ((1u64 << 33) - 1), 0, "reserved written as 0");
        // Default value, computed by hand: 1<<60 | backlight
        // 2<<53 | legacy font 1<<49 | scan 30<<41 | tier bit 39
        // (index 0 = 16px) | screen timeout bit 36 + index 2<<33
        // (5 分钟默认档）。
        assert_eq!(
            Settings::default().pack(),
            (1u64 << 60)
                | (2u64 << 53)
                | (1u64 << 49)
                | (30u64 << 41)
                | (1u64 << 39)
                | (1u64 << 36)
                | (2u64 << 33)
        );
    }

    #[test]
    fn zero_and_unknown_version_mean_use_defaults() {
        assert_eq!(Settings::unpack(0), None);
        for version in [2u64, 15] {
            assert_eq!(Settings::unpack(version << 60), None);
        }
    }

    #[test]
    fn reserved_bits_ignored_and_levels_clamped() {
        // A future firmware sets reserved bits and higher levels;
        // pin/wake must survive, levels clamp to our maxima.
        let raw = Settings {
            pin_enabled: true,
            wake_target: WakeTarget::LockScreen,
            home_back_locks: false,
            backlight_level: MAX_BACKLIGHT_LEVEL,
            font_size: FontSize::Px24,
            wifi_scan_timeout_secs: DEFAULT_WIFI_SCAN_TIMEOUT_SECS,
            dark_mode: false,
            screen_timeout: ScreenTimeout::Min5,
            perf_overlay: true,
        }
        .pack()
            | ((1u64 << 33) - 1) // all reserved bits set
            | (0xFu64 << 53) // backlight level 15
            | (0x3u64 << 37); // font tier index 3 (future tier)
        let s = Settings::unpack(raw).expect("version 1");
        assert!(s.pin_enabled);
        assert_eq!(s.wake_target, WakeTarget::LockScreen);
        assert_eq!(s.backlight_level, MAX_BACKLIGHT_LEVEL);
        assert_eq!(s.font_size, FontSize::Px24, "future tier clamps to max");
        // Packing an out-of-range struct clamps instead of spilling
        // into neighbouring fields.
        let wild = Settings {
            backlight_level: 200,
            ..Settings::default()
        };
        assert_eq!(Settings::unpack(wild.pack()), Some(wild.normalized()));
        assert_eq!(wild.backlight_percent(), 100);
    }

    #[test]
    fn wifi_scan_timeout_defaults_and_round_trips() {
        assert_eq!(
            Settings::default().wifi_scan_timeout_secs,
            DEFAULT_WIFI_SCAN_TIMEOUT_SECS
        );
        assert_eq!(DEFAULT_WIFI_SCAN_TIMEOUT_SECS, 30);
        for secs in WIFI_SCAN_TIMEOUT_OPTIONS_SECS {
            let s = Settings {
                wifi_scan_timeout_secs: secs,
                ..Settings::default()
            };
            assert_eq!(Settings::unpack(s.pack()), Some(s), "{secs}s");
        }
    }

    #[test]
    fn wifi_scan_timeout_old_data_and_clamping() {
        // 扫描时长字段出现之前打包的值：该段为 0，解包回退默认，
        // 其余设置不受影响（不用升版本号）。
        let old_raw = (1u64 << 60) | (2u64 << 53) | (1u64 << 49);
        let s = Settings::unpack(old_raw).expect("version 1");
        assert_eq!(s.wifi_scan_timeout_secs, 30);
        assert_eq!(s.backlight_level, 2);
        // 归一：0 回退默认，过小/过大钳制。
        assert_eq!(normalize_wifi_scan_timeout_secs(0), 30);
        assert_eq!(
            normalize_wifi_scan_timeout_secs(1),
            MIN_WIFI_SCAN_TIMEOUT_SECS
        );
        assert_eq!(
            normalize_wifi_scan_timeout_secs(999),
            MAX_WIFI_SCAN_TIMEOUT_SECS
        );
        assert_eq!(normalize_wifi_scan_timeout_secs(45), 45);
        // 损坏值 255 秒解包钳到上限，不丢整包设置。
        let raw = Settings::default().pack() | (0xFFu64 << 41);
        let s = Settings::unpack(raw).expect("version 1");
        assert_eq!(s.wifi_scan_timeout_secs, MAX_WIFI_SCAN_TIMEOUT_SECS);
    }

    #[test]
    fn wifi_scan_timeout_stepping_walks_options() {
        assert_eq!(next_wifi_scan_timeout_secs(30), 45);
        assert_eq!(prev_wifi_scan_timeout_secs(30), 15);
        assert_eq!(next_wifi_scan_timeout_secs(120), 120);
        assert_eq!(prev_wifi_scan_timeout_secs(10), 10);
        // 不在档位表里的值跳到相邻档位。
        assert_eq!(next_wifi_scan_timeout_secs(20), 30);
        assert_eq!(prev_wifi_scan_timeout_secs(20), 15);
        // 从默认出发步进到顶再回来，档位单调。
        let mut secs = WIFI_SCAN_TIMEOUT_OPTIONS_SECS[0];
        for &expected in &WIFI_SCAN_TIMEOUT_OPTIONS_SECS[1..] {
            secs = next_wifi_scan_timeout_secs(secs);
            assert_eq!(secs, expected);
        }
    }

    #[test]
    fn dark_mode_defaults_light_and_round_trips() {
        assert!(!Settings::default().dark_mode);
        let dark = Settings {
            dark_mode: true,
            ..Settings::default()
        };
        assert_eq!(Settings::unpack(dark.pack()), Some(dark));
        // 深色位出现之前打包的旧数据：bit 40 为 0，解包浅色。
        let old_raw = (1u64 << 60) | (2u64 << 53) | (1u64 << 49) | (30u64 << 41);
        assert!(!Settings::unpack(old_raw).expect("version 1").dark_mode);
    }

    #[test]
    fn level_tables_are_monotonic() {
        assert!(BACKLIGHT_PERCENTS.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(FONT_SIZE_TIERS_PX, [16, 20, 24]);
        assert_eq!(FontSize::default().px(), 16);
    }

    #[test]
    fn font_size_old_data_migrates_from_legacy_level() {
        // 三档位出现之前打包的值：bit 39 为 0，legacy level
        // 0/1/2/3 = 14/16/18/20px，映射 16/16/20/20 档，
        // 其余设置不受影响（不用升版本号）。
        for (level, expected) in [
            (0u64, FontSize::Px16),
            (1, FontSize::Px16),
            (2, FontSize::Px20),
            (3, FontSize::Px20),
            (15, FontSize::Px20),
        ] {
            let old_raw = (1u64 << 60) | (2u64 << 53) | (level << 49) | (30u64 << 41);
            let s = Settings::unpack(old_raw).expect("version 1");
            assert_eq!(s.font_size, expected, "legacy level {level}");
            assert_eq!(s.backlight_level, 2);
            // 迁移后重新打包再解包，档位稳定不漂移。
            assert_eq!(Settings::unpack(s.pack()), Some(s));
        }
        // 旧默认打包（level 1）迁移后仍是 16px，不被新档位
        // 编码误读成 20px。
        let old_default = (1u64 << 60) | (2u64 << 53) | (1u64 << 49) | (30u64 << 41);
        assert_eq!(Settings::unpack(old_default).expect("v1").font_px(), 16);
    }

    #[test]
    fn font_size_tiers_round_trip_and_cycle() {
        for tier in FontSize::ALL {
            let s = Settings {
                font_size: tier,
                ..Settings::default()
            };
            assert_eq!(Settings::unpack(s.pack()), Some(s), "{tier:?}");
            assert_eq!(s.font_px(), tier.px());
        }
        // 点按循环 16 -> 20 -> 24 -> 16。
        assert_eq!(FontSize::Px16.next(), FontSize::Px20);
        assert_eq!(FontSize::Px20.next(), FontSize::Px24);
        assert_eq!(FontSize::Px24.next(), FontSize::Px16);
        assert_eq!(FontSize::from_index(99), FontSize::Px24);
    }

    #[test]
    fn font_size_degrades_without_tf_tier() {
        // 16px 内置兜底恒可显示；20/24 缺 TF 档回退 16px，
        // 有 TF 档真显示。档位本身不因降级改变。
        assert!(!FontSize::Px16.is_degraded(false));
        assert_eq!(FontSize::Px16.effective_px(false), 16);
        for tier in [FontSize::Px20, FontSize::Px24] {
            assert!(tier.is_degraded(false), "{tier:?}");
            assert_eq!(tier.effective_px(false), 16);
            assert!(!tier.is_degraded(true));
            assert_eq!(tier.effective_px(true), tier.px());
        }
        assert_eq!(FontSize::Px20.tf_file_name(), "font20.bin");
        assert_eq!(FontSize::Px24.tf_file_name(), "font24.bin");
    }

    #[test]
    fn screen_timeout_defaults_round_trips_and_cycles() {
        assert_eq!(Settings::default().screen_timeout, ScreenTimeout::Min5);
        assert_eq!(ScreenTimeout::default().duration_ms(), Some(300_000));
        for tier in ScreenTimeout::ALL {
            let s = Settings {
                screen_timeout: tier,
                perf_overlay: true,
                ..Settings::default()
            };
            assert_eq!(Settings::unpack(s.pack()), Some(s), "{tier:?}");
        }
        assert_eq!(ScreenTimeout::Min1.duration_ms(), Some(60_000));
        assert_eq!(ScreenTimeout::Min3.duration_ms(), Some(180_000));
        assert_eq!(ScreenTimeout::Min10.duration_ms(), Some(600_000));
        assert_eq!(ScreenTimeout::Off.duration_ms(), None);
        // 点按循环 1 -> 3 -> 5 -> 10 -> 关 -> 1。
        let mut t = ScreenTimeout::Min1;
        for expected in [
            ScreenTimeout::Min3,
            ScreenTimeout::Min5,
            ScreenTimeout::Min10,
            ScreenTimeout::Off,
            ScreenTimeout::Min1,
        ] {
            t = t.next();
            assert_eq!(t, expected);
        }
        assert_eq!(ScreenTimeout::from_index(99), ScreenTimeout::Off);
    }

    #[test]
    fn screen_timeout_old_data_defaults_to_5min() {
        // 档位出现之前打包的值：bit 36 为 0，解包回退默认
        // 5 分钟，其余设置不受影响（不用升版本号）。
        let old_raw = (1u64 << 60) | (2u64 << 53) | (1u64 << 49) | (30u64 << 41) | (1u64 << 39);
        let s = Settings::unpack(old_raw).expect("version 1");
        assert_eq!(s.screen_timeout, ScreenTimeout::Min5);
        assert_eq!(Settings::unpack(s.pack()), Some(s));
    }
}
