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
//! - **font size level** (52..=49): `0..=`[`MAX_FONT_SIZE_LEVEL`],
//!   see [`Settings::font_px`].
//! - **Wi-Fi scan timeout** (48..=41): single-scan time cap in
//!   seconds, see [`Settings::wifi_scan_timeout_secs`]. This field
//!   was carved out of the reserved bits, so values packed before it
//!   existed carry `0` here and unpack as the default (30s) — old
//!   NVS data keeps working without a version bump.
//! - **reserved** (40..=0): written as 0, ignored on unpack, for
//!   future settings (sleep-timeout档位， …) within version 1;
//!   bit 40 is `dark_mode` (carved out the same way, old data = light).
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

/// Highest font size level (levels are `0..=MAX`, 4 steps).
pub const MAX_FONT_SIZE_LEVEL: u8 = 3;
/// Font pixel size per level, index = level. Level 1 = 16px, the
/// [`crate::layout::LayoutConfig`] default; other levels need the
/// caller to recompute chars/lines per page from the pixel size.
pub const FONT_SIZE_PX: [u16; MAX_FONT_SIZE_LEVEL as usize + 1] = [14, 16, 18, 20];
/// Default font size level (16px).
pub const DEFAULT_FONT_SIZE_LEVEL: u8 = 1;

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
    /// `0..=`[`MAX_FONT_SIZE_LEVEL`], clamped on pack/unpack.
    pub font_size_level: u8,
    /// Wi-Fi 单次扫描时长上限（秒），默认 30，归一规则见
    /// [`normalize_wifi_scan_timeout_secs`]。只在用户手动点
    /// 「扫描」时生效一次，不自动扫描（省电，见 `wifi` 模块）。
    pub wifi_scan_timeout_secs: u16,
    /// 深色模式（bit 40，reserved 区划出）。默认 `false` 浅色
    /// 米白；旧 NVS 数据此位为 0，解包即浅色，无需升版本。
    /// 配色 token 见 [`crate::theme`]。
    pub dark_mode: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            pin_enabled: false,
            wake_target: WakeTarget::default(),
            home_back_locks: false,
            backlight_level: DEFAULT_BACKLIGHT_LEVEL,
            font_size_level: DEFAULT_FONT_SIZE_LEVEL,
            wifi_scan_timeout_secs: DEFAULT_WIFI_SCAN_TIMEOUT_SECS,
            dark_mode: false,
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
            font_size_level: self.font_size_level.min(MAX_FONT_SIZE_LEVEL),
            wifi_scan_timeout_secs: normalize_wifi_scan_timeout_secs(self.wifi_scan_timeout_secs),
            ..*self
        }
    }

    /// Backlight percent for the current level (clamped).
    pub fn backlight_percent(&self) -> u8 {
        BACKLIGHT_PERCENTS[usize::from(self.backlight_level.min(MAX_BACKLIGHT_LEVEL))]
    }

    /// Font pixel size for the current level (clamped).
    pub fn font_px(&self) -> u16 {
        FONT_SIZE_PX[usize::from(self.font_size_level.min(MAX_FONT_SIZE_LEVEL))]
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
            | (u64::from(s.font_size_level) << 49)
            | (u64::from(s.wifi_scan_timeout_secs) << 41)
            | (u64::from(s.dark_mode) << 40)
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
                font_size_level: ((raw >> 49) & 0xF) as u8,
                // 旧数据此段为 0，normalized 会回退默认 30 秒。
                wifi_scan_timeout_secs: ((raw >> 41) & 0xFF) as u16,
                dark_mode: raw & (1 << 40) != 0,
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
                        for font_size_level in 0..=MAX_FONT_SIZE_LEVEL {
                            let s = Settings {
                                pin_enabled,
                                wake_target,
                                home_back_locks,
                                backlight_level,
                                font_size_level,
                                wifi_scan_timeout_secs: DEFAULT_WIFI_SCAN_TIMEOUT_SECS,
                                dark_mode: false,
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
            font_size_level: 3,
            wifi_scan_timeout_secs: 45,
            dark_mode: true,
        };
        let raw = s.pack();
        assert_eq!(raw >> 60, 1, "version");
        assert_ne!(raw & (1 << 59), 0, "pin_enabled");
        assert_ne!(raw & (1 << 58), 0, "wake=LockScreen");
        assert_ne!(raw & (1 << 57), 0, "home_back_locks");
        assert_eq!((raw >> 53) & 0xF, 4, "backlight level");
        assert_eq!((raw >> 49) & 0xF, 3, "font size level");
        assert_eq!((raw >> 41) & 0xFF, 45, "wifi scan timeout");
        assert_ne!(raw & (1 << 40), 0, "dark_mode");
        assert_eq!(raw & ((1u64 << 40) - 1), 0, "reserved written as 0");
        // Default value, computed by hand:
        // 1<<60 | backlight 2<<53 | font 1<<49 | scan timeout 30<<41.
        assert_eq!(
            Settings::default().pack(),
            (1u64 << 60) | (2u64 << 53) | (1u64 << 49) | (30u64 << 41)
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
            font_size_level: MAX_FONT_SIZE_LEVEL,
            wifi_scan_timeout_secs: DEFAULT_WIFI_SCAN_TIMEOUT_SECS,
            dark_mode: false,
        }
        .pack()
            | ((1u64 << 40) - 1) // all reserved bits set
            | (0xFu64 << 53) // backlight level 15
            | (0xFu64 << 49); // font level 15
        let s = Settings::unpack(raw).expect("version 1");
        assert!(s.pin_enabled);
        assert_eq!(s.wake_target, WakeTarget::LockScreen);
        assert_eq!(s.backlight_level, MAX_BACKLIGHT_LEVEL);
        assert_eq!(s.font_size_level, MAX_FONT_SIZE_LEVEL);
        // Packing an out-of-range struct clamps instead of spilling
        // into neighbouring fields.
        let wild = Settings {
            backlight_level: 200,
            font_size_level: 255,
            ..Settings::default()
        };
        assert_eq!(Settings::unpack(wild.pack()), Some(wild.normalized()));
        assert_eq!(wild.backlight_percent(), 100);
        assert_eq!(wild.font_px(), 20);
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
        assert!(FONT_SIZE_PX.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(FONT_SIZE_PX[DEFAULT_FONT_SIZE_LEVEL as usize], 16);
    }
}
