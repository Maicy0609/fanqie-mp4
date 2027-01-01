//! 睡眠状态机骨架：分支 A / B（方案书 §5.3）。
//!
//! 分支取决于到货实测（方案书 §7 验收第 3 项：测触摸 INT）：
//! - **分支 A**：INT 脉冲能唤醒睡眠 → 阅读静止 10~15s 进 light sleep
//!   （屏保持 GRAM 画面、背光 LEDC 保持 5%），触摸唤醒翻页；
//!   空闲 30s+ 关背光、存书签、deep sleep，唤醒只用触摸 INT。
//! - **分支 B**：INT 不存在/不能唤醒 → 静态省电靠降频+降背光，
//!   或定时器唤醒每 200ms 轮询触摸（平均多约 0.3~0.6mA、
//!   平均延迟 100~250ms，点按短于轮询间隔可能被错过）；
//!   deep sleep 唤醒靠 P2 外接按键（RTC GPIO，避开 strapping）。
//!
//! ## 硬约束（两支都适用，违反会砖或进下载模式）
//!
//! - **禁止 Deep Standby**（屏的深度待机）：退出需 RESX 脉冲，
//!   本板 RST 与 EN 共网，只能整机复位退出。本模块不发该命令，
//!   display 模块也不提供入口，不要加。
//! - **深睡不用 BOOT 唤醒**：BOOT 按住唤醒可能进下载模式。
//!   enter_deep_sleep 对唤醒掩码做 BOOT 位检查，含 GPIO0 直接拒绝。
//! - 深睡前保守做法是**不发 Sleep In(0x10)**、只关背光：
//!   Sleep In 后触摸是否还扫描/发 INT 脉冲手册未承诺，实测后决定。
//! - EXT1 所有脚共用同一电平判定，S3 用 ANY_LOW（任一脚低唤醒），
//!   适配 INT 负脉冲 + 按键低有效。GPIO wakeup 仅 light sleep，
//!   deep sleep 必须 EXT1（或 EXT0）。
//! - 唤醒后引脚被配为 RTC IO，作普通 GPIO 前必须
//!   `rtc_gpio_deinit()`；light sleep 唤醒后还须
//!   `rtc_gpio_hold_dis()` 解除 hold。见 restore_pins_after_wake()。
//! - 深睡时内部上拉保持：RTC_PERIPH 电源域保持上电
//!   （esp_sleep_pd_config ON），否则 INT/按键上拉丢失、
//!   引脚浮空可能误唤醒或永不唤醒。
//! - 入睡前确认 INT 已回高：低电平（ANY_LOW / GPIO 低电平唤醒）
//!   会立即唤醒，等于没睡还空转。
//! - 深睡唤醒 = 整机重启路径：重新初始化 LCD + 重绘首帧，
//!   背光等首帧就绪后再开；不要假设 SLPOUT 后旧图还在。
//!
//! 本模块当前只提供状态机判定与入睡/唤醒原语，main 里睡眠默认
//! 关闭（SLEEP_ENABLED=false），等 INT 实测决定分支后再打开。

use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

/// 阅读静止多久进 light sleep（方案书 §5.3：10~15s）。
pub const LIGHT_SLEEP_AFTER_SECS: u64 = 12;
/// 空闲多久进 deep sleep（方案书 §5.3：30s 以上）。
pub const DEEP_SLEEP_AFTER_SECS: u64 = 30;
/// 分支 B 定时轮询间隔（方案书 §5.3：压到 200ms 档）。
pub const BRANCH_B_POLL_MS: u64 = 200;

/// 唤醒分支。实测前默认 B（轮询一定成立，A 是优化）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeBranch {
    /// INT 脉冲可唤醒 light/deep sleep。
    // 骨架阶段 main 写死分支 B，INT 实测后切 A；变体先保留。
    #[allow(dead_code)]
    AIntWake,
    /// INT 不可用：定时轮询 + 外接按键唤醒深睡。
    /// external_button_gpio 必须是 RTC GPIO（0~21）且非 strapping
    /// （避开 0/3/45/46，推荐 P2 上的 6/7/9/14）。
    BTimerPoll { external_button_gpio: Option<i32> },
}

impl Default for WakeBranch {
    fn default() -> Self {
        WakeBranch::BTimerPoll {
            external_button_gpio: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReaderAction {
    /// 继续阅读/轮询。
    StayAwake,
    /// 进 light sleep（屏保持画面）。
    EnterLightSleep,
    /// 关背光、存书签、进 deep sleep。
    EnterDeepSleep,
}

/// 空闲计时状态机。只做判定，不直接入睡——入睡前的主流程
/// （存书签、关背光、确认 INT 回高）由 main 编排。
#[derive(Debug)]
pub struct IdleTracker {
    last_activity_secs: u64,
}

impl IdleTracker {
    pub fn new(now_secs: u64) -> Self {
        Self {
            last_activity_secs: now_secs,
        }
    }

    /// 翻页/触摸/按键时调用，重置空闲计时。
    pub fn note_activity(&mut self, now_secs: u64) {
        self.last_activity_secs = now_secs;
    }

    pub fn tick(&self, now_secs: u64) -> ReaderAction {
        let idle = now_secs.saturating_sub(self.last_activity_secs);
        if idle >= DEEP_SLEEP_AFTER_SECS {
            ReaderAction::EnterDeepSleep
        } else if idle >= LIGHT_SLEEP_AFTER_SECS {
            ReaderAction::EnterLightSleep
        } else {
            ReaderAction::StayAwake
        }
    }
}

/// DFS 配置：CPU 80~240MHz 动态调频。max 240 只在
/// CpuBoost 持有期间（渲染+flush 约百 ms）到达，平时
/// DFS 停 min 80MHz；整屏渲染 PSRAM 逐像素是页面跳转
/// 延迟大头，160→240 约 1.5×。
/// light_sleep_enable=false：自动 light sleep 会和手动状态机
/// 打架（背光/INT 时序不可控），睡眠时机由状态机显式决定。
pub fn configure_pm() -> Result<()> {
    let mut config: sys::esp_pm_config_t = unsafe { core::mem::zeroed() };
    config.max_freq_mhz = 240;
    config.min_freq_mhz = 80;
    config.light_sleep_enable = false;
    unsafe {
        check(sys::esp_pm_configure(
            &config as *const _ as *const core::ffi::c_void,
        ))?;
        // 渲染加速锁：DFS 下无 lock 时 CPU 停在 min 80MHz，
        // 整屏渲染+flush 全程半速（2026-12-31 真机点按延迟
        // 几百毫秒主因之一）。锁在 configure 时建好，
        // CpuBoost 只 acquire/release。
        let mut handle: sys::esp_pm_lock_handle_t = core::ptr::null_mut();
        if sys::esp_pm_lock_create(
            sys::esp_pm_lock_type_t_ESP_PM_CPU_FREQ_MAX,
            0,
            c"render".as_ptr(),
            &mut handle,
        ) == sys::ESP_OK
        {
            CPU_LOCK.store(handle as usize, core::sync::atomic::Ordering::Relaxed);
        } else {
            log::warn!("power: CPU freq lock create failed, render stays at DFS min");
        }
    }
    Ok(())
}

static CPU_LOCK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// RAII：持有期间 CPU 钉在 max 240MHz（渲染/flush 用），
/// drop 释放回 DFS。锁没建成（QEMU/PM 关）时为空操作。
pub struct CpuBoost;

impl CpuBoost {
    pub fn acquire() -> Self {
        let handle = CPU_LOCK.load(core::sync::atomic::Ordering::Relaxed);
        if handle != 0 {
            unsafe {
                let _ = sys::esp_pm_lock_acquire(handle as sys::esp_pm_lock_handle_t);
            }
        }
        Self
    }
}

impl Drop for CpuBoost {
    fn drop(&mut self) {
        let handle = CPU_LOCK.load(core::sync::atomic::Ordering::Relaxed);
        if handle != 0 {
            unsafe {
                let _ = sys::esp_pm_lock_release(handle as sys::esp_pm_lock_handle_t);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WakeCause {
    Timer,
    TouchInt,
    ExternalButton,
    Other(u32),
}

/// 进 light sleep，唤醒后返回原因。屏保持 GRAM 画面，
/// 背光靠 LEDC RC_FAST_CLK + KEEP_ALIVE 维持（见 backlight）。
///
/// 调用方入睡前必须：确认 INT 回高（分支 A）、刷完当前帧。
/// 本函数在 INT 为低时直接返回 TouchInt 不入睡，避免立即唤醒空转。
pub fn enter_light_sleep(branch: WakeBranch) -> Result<WakeCause> {
    unsafe {
        // 清掉之前可能残留的唤醒源配置，避免串话。
        check(sys::esp_sleep_disable_wakeup_source(
            sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_ALL,
        ))?;

        match branch {
            WakeBranch::AIntWake => {
                if sys::gpio_get_level(board::TOUCH_INT) == 0 {
                    log::debug!("light sleep skipped: INT still low");
                    return Ok(WakeCause::TouchInt);
                }
                // GPIO wakeup（仅 light sleep）：INT 低电平唤醒。
                // INT 是负脉冲，脉冲宽度是否够触发电平判定待实测；
                // 不够就退回分支 B 定时轮询。
                check(sys::gpio_wakeup_enable(
                    board::TOUCH_INT,
                    sys::gpio_int_type_t_GPIO_INTR_LOW_LEVEL,
                ))?;
                check(sys::esp_sleep_enable_gpio_wakeup())?;
            }
            WakeBranch::BTimerPoll { .. } => {
                check(sys::esp_sleep_enable_timer_wakeup(BRANCH_B_POLL_MS * 1000))?;
            }
        }

        log::info!("entering light sleep ({branch:?})");
        check(sys::esp_light_sleep_start())?;
        let cause = wake_cause();
        log::info!("woke from light sleep: {cause:?}");

        // 唤醒后解除 GPIO wakeup 与 RTC hold，引脚交还普通 GPIO。
        let _ = sys::gpio_wakeup_disable(board::TOUCH_INT);
        restore_pins_after_wake();
        Ok(cause)
    }
}

/// 进 deep sleep（不返回，唤醒即重启走 main 初始化路径）。
///
/// 调用方入睡前必须：存书签（commit）、关背光。
/// 本函数负责：唤醒源配置（EXT1 ANY_LOW）、上拉保持、
/// BOOT 唤醒拒绝检查。不发 Sleep In、不进 Deep Standby（见模块头）。
pub fn enter_deep_sleep(branch: WakeBranch) -> Result<core::convert::Infallible> {
    // EXT1 只能用 RTC GPIO(0~21)：新板 INT=47 不在范围内，
    // deep sleep 不能靠触摸唤醒（light sleep GPIO 唤醒可以）。
    if matches!(branch, WakeBranch::AIntWake) && board::TOUCH_INT > board::RTC_GPIO_MAX {
        log::error!(
            "deep sleep refused: touch INT GPIO{} is not an RTC GPIO (EXT1 unavailable)",
            board::TOUCH_INT
        );
        return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>());
    }
    let mask: u64 = match branch {
        WakeBranch::AIntWake => 1u64 << board::TOUCH_INT,
        WakeBranch::BTimerPoll {
            external_button_gpio: Some(gpio),
        } => {
            if !(0..=board::RTC_GPIO_MAX).contains(&gpio) {
                log::error!("external wake button GPIO{gpio} is not an RTC GPIO");
                return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>());
            }
            1u64 << gpio
        }
        WakeBranch::BTimerPoll {
            external_button_gpio: None,
        } => {
            // 无唤醒源的深睡等于关机（只能拔线/RESET 恢复）。
            // 明确拒绝，避免误入后以为固件死了。
            log::error!("deep sleep refused: branch B without external wake button");
            return Err(sys::EspError::from_infallible::<
                { sys::ESP_ERR_INVALID_STATE },
            >());
        }
    };

    // 硬约束：深睡不用 BOOT 唤醒（按住唤醒可能进下载模式）。
    if mask & (1u64 << board::BOOT_BUTTON) != 0 {
        log::error!("deep sleep refused: BOOT wakeup is forbidden");
        return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_INVALID_ARG }>());
    }

    unsafe {
        check(sys::esp_sleep_disable_wakeup_source(
            sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_ALL,
        ))?;

        // 唤醒脚内部上拉 + RTC_PERIPH 保持上电，深睡期间上拉不丢。
        let mut pins = mask;
        while pins != 0 {
            let gpio = pins.trailing_zeros() as i32;
            check(sys::rtc_gpio_pullup_en(gpio))?;
            check(sys::rtc_gpio_pulldown_dis(gpio))?;
            pins &= pins - 1;
        }
        check(sys::esp_sleep_pd_config(
            sys::esp_sleep_pd_domain_t_ESP_PD_DOMAIN_RTC_PERIPH,
            sys::esp_sleep_pd_option_t_ESP_PD_OPTION_ON,
        ))?;

        check(sys::esp_sleep_enable_ext1_wakeup_io(
            mask,
            sys::esp_sleep_ext1_wakeup_mode_t_ESP_EXT1_WAKEUP_ANY_LOW,
        ))?;

        log::info!("entering deep sleep, wake mask {mask:#x} ({branch:?})");
        // 日志刷完再睡，否则最后一行可能丢在 UART 缓冲里。
        sys::esp_deep_sleep_start();
    }
}

/// 进 light sleep 并定时唤醒（验收模式电流测量用，
/// docs/acceptance.md 第 1/3/4/5 项）。wake_on_int=true 时
/// 额外开 GPIO3 低电平唤醒（分支 A 语义，INT 已为低则
/// 不入睡、直接返回 TouchInt，与 enter_light_sleep 一致）；
/// 定时唤醒始终开，保证测电流时不会睡死。阅读器状态机
/// 不用这个函数（它走 enter_light_sleep 的分支判定）。
#[cfg(all(feature = "acceptance", not(feature = "qemu")))]
pub fn enter_light_sleep_timed(secs: u64, wake_on_int: bool) -> Result<WakeCause> {
    unsafe {
        check(sys::esp_sleep_disable_wakeup_source(
            sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_ALL,
        ))?;
        if wake_on_int {
            if sys::gpio_get_level(board::TOUCH_INT) == 0 {
                log::warn!("light sleep skipped: INT still low");
                return Ok(WakeCause::TouchInt);
            }
            check(sys::gpio_wakeup_enable(
                board::TOUCH_INT,
                sys::gpio_int_type_t_GPIO_INTR_LOW_LEVEL,
            ))?;
            check(sys::esp_sleep_enable_gpio_wakeup())?;
        }
        check(sys::esp_sleep_enable_timer_wakeup(secs * 1_000_000))?;
        log::info!("entering light sleep timed {secs}s wake_on_int={wake_on_int}");
        check(sys::esp_light_sleep_start())?;
        let cause = wake_cause();
        log::info!("woke from light sleep: {cause:?}");
        let _ = sys::gpio_wakeup_disable(board::TOUCH_INT);
        restore_pins_after_wake();
        Ok(cause)
    }
}

/// 进 deep sleep 并定时唤醒（验收模式电流测量用）。唤醒即
/// 整机重启，启动日志 reset=DEEPSLEEP、wake_cause 区分
/// TIMER / EXT1。wake_on_int=true 时额外开 GPIO3 EXT1
/// ANY_LOW 唤醒测 INT 能否唤醒深睡（验收第 3 项），代价是
/// RTC_PERIPH 保持上电保上拉、深睡电流略高，记录时与纯
/// 定时档分开。INT 当前为低时拒绝入睡（会立即唤醒，
/// 测不到电流还误判 INT 唤醒成功）。深睡不用 BOOT 唤醒
/// 的硬约束不变（本函数唤醒源只有定时器与 GPIO3）。
/// 调用方入睡前必须关背光（与 enter_deep_sleep 同口径）。
#[cfg(all(feature = "acceptance", not(feature = "qemu")))]
pub fn enter_deep_sleep_timed(secs: u64, wake_on_int: bool) -> Result<core::convert::Infallible> {
    unsafe {
        if wake_on_int && sys::gpio_get_level(board::TOUCH_INT) == 0 {
            log::error!("deep sleep refused: INT still low (would wake immediately)");
            return Err(sys::EspError::from_infallible::<
                { sys::ESP_ERR_INVALID_STATE },
            >());
        }
        check(sys::esp_sleep_disable_wakeup_source(
            sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_ALL,
        ))?;
        if wake_on_int {
            check(sys::rtc_gpio_pullup_en(board::TOUCH_INT))?;
            check(sys::rtc_gpio_pulldown_dis(board::TOUCH_INT))?;
            check(sys::esp_sleep_pd_config(
                sys::esp_sleep_pd_domain_t_ESP_PD_DOMAIN_RTC_PERIPH,
                sys::esp_sleep_pd_option_t_ESP_PD_OPTION_ON,
            ))?;
            check(sys::esp_sleep_enable_ext1_wakeup_io(
                1u64 << board::TOUCH_INT,
                sys::esp_sleep_ext1_wakeup_mode_t_ESP_EXT1_WAKEUP_ANY_LOW,
            ))?;
        }
        check(sys::esp_sleep_enable_timer_wakeup(secs * 1_000_000))?;
        log::info!("entering deep sleep timed {secs}s wake_on_int={wake_on_int}");
        sys::esp_deep_sleep_start();
    }
}

/// 唤醒后把 INT 引脚从 RTC IO 交还普通 GPIO。
/// deep sleep 唤醒走重启路径时 IDF 已复位引脚状态，调用也无害；
/// light sleep 唤醒后必须调用（hold 不解除引脚电平会被锁死）。
pub fn restore_pins_after_wake() {
    unsafe {
        let _ = sys::rtc_gpio_hold_dis(board::TOUCH_INT);
        let _ = sys::rtc_gpio_deinit(board::TOUCH_INT);
    }
}

/// 本次启动是不是深睡唤醒（唤醒走整机重启路径，main 靠它
/// 决定首屏：深睡唤醒按设置回阅读页/锁屏，冷启动按 PIN
/// 有无进锁屏/主屏）。light sleep 不重启、不会走到这里；
/// 冷启动/复位时唤醒原因是 UNDEFINED。
pub fn woke_from_deep_sleep() -> bool {
    let cause = unsafe { sys::esp_sleep_get_wakeup_cause() };
    cause != sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_UNDEFINED
}

fn wake_cause() -> WakeCause {
    let cause = unsafe { sys::esp_sleep_get_wakeup_cause() };
    match cause {
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_TIMER => WakeCause::Timer,
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_GPIO => WakeCause::TouchInt,
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_EXT1 => {
            let status = unsafe { sys::esp_sleep_get_ext1_wakeup_status() };
            if status & (1u64 << board::TOUCH_INT) != 0 {
                WakeCause::TouchInt
            } else {
                WakeCause::ExternalButton
            }
        }
        other => WakeCause::Other(other),
    }
}

/// 软件关机：deep sleep 且不设任何唤醒源。板子无电源键，
/// 电池供电时这是最低功耗待机，RESET 或拔插 USB 恢复；
/// USB 供电时拔线即断电。调用方入睡前必须存书签、关
/// 背光、断 Wi-Fi。本函数不返回。
#[cfg_attr(feature = "qemu", allow(dead_code))]
pub fn enter_power_off() -> core::convert::Infallible {
    unsafe {
        let _ = sys::esp_sleep_disable_wakeup_source(sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_ALL);
        log::info!("power off: deep sleep without wake source (RESET/USB to boot)");
        sys::esp_deep_sleep_start();
    }
}
