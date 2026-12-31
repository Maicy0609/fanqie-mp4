//! 背光：GPIO1 高有效 LEDC PWM（方案书 §4、§5.3）。
//!
//! 为什么不用 esp-idf-hal 的 LedcDriver：hal 的 TimerConfig 只暴露
//! frequency / resolution，时钟源写死 LEDC_AUTO_CLK，通道配置也不暴露
//! sleep_mode。而 light sleep 保持背光低亮需要两个 C 层设置：
//!   1. LEDC 时钟源选 RC_FAST_CLK —— 睡眠时 APB/PLL 时钟停，
//!      只有 RC_FAST 还在跑，PWM 才能维持；
//!   2. 通道 sleep_mode = LEDC_SLEEP_MODE_KEEP_ALIVE —— 睡眠时
//!      LEDC 电源域不关电（代价是多出的睡眠电流计入实测，§5.3）。
//!
//! 所以这里直接走 esp-idf-sys FFI 手填结构体。
//!
//! TODO(上板验证): RC_FAST_CLK 实际频率与 10kHz/9bit 组合能否精确
//! 达成、LEDC 驱动是否自动降分辨率；低亮 5% 下有无可见闪烁/啸叫。
//! 若 RC_FAST 达不到，退路是降 PWM 频率或睡眠时关背光（改状态机）。

use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

/// PWM 频率。RC_FAST 约 8~17MHz 量级，10kHz × 512(9bit) ≈ 5.12MHz
/// 在其可达范围内；再高（如 20kHz×10bit=20.48MHz）大概率超限。
const PWM_FREQ_HZ: u32 = 10_000;
/// 占空比分辨率 9 bit（0..=511）。5% ≈ 26/511，低亮步进够细。
const DUTY_MAX: u32 = 511;
/// 阅读默认亮度（方案书 §3.1 保守口径：背光 5%）。
pub const DEFAULT_PERCENT: u8 = 5;

pub struct Backlight {
    percent: u8,
    permille: u16,
}

impl Backlight {
    /// 初始化 LEDC timer0/channel0 → GPIO1，初始占空比 0（灭）。
    /// 背光必须等首帧渲染就绪后再开（深睡唤醒同理，方案书 §5.3），
    /// 所以这里不直接亮，调用方显式 set_percent。
    pub fn new() -> Result<Self> {
        unsafe {
            // 手填结构体：bindgen 生成的 C 结构体先 zeroed 再逐字段赋值，
            // 避免枚举全部字段（IDF 版本间字段增减时只改这里）。
            let mut timer: sys::ledc_timer_config_t = core::mem::zeroed();
            timer.speed_mode = sys::ledc_mode_t_LEDC_LOW_SPEED_MODE;
            timer.duty_resolution = sys::ledc_timer_bit_t_LEDC_TIMER_9_BIT;
            timer.timer_num = sys::ledc_timer_t_LEDC_TIMER_0;
            timer.freq_hz = PWM_FREQ_HZ;
            // 关键：RC_FAST_CLK，light sleep 中 PWM 不停。
            // 命名对表 bindings：ledc_clk_cfg_t 是
            // soc_periph_ledc_clk_src_legacy_t 的别名，枚举值带的是
            // 原类型名前缀，不是别名前缀。
            timer.clk_cfg = sys::soc_periph_ledc_clk_src_legacy_t_LEDC_USE_RC_FAST_CLK;
            check(sys::ledc_timer_config(&timer))?;

            let mut channel: sys::ledc_channel_config_t = core::mem::zeroed();
            channel.gpio_num = board::BACKLIGHT;
            channel.speed_mode = sys::ledc_mode_t_LEDC_LOW_SPEED_MODE;
            channel.channel = sys::ledc_channel_t_LEDC_CHANNEL_0;
            channel.intr_type = sys::ledc_intr_type_t_LEDC_INTR_DISABLE;
            channel.timer_sel = sys::ledc_timer_t_LEDC_TIMER_0;
            channel.duty = 0;
            channel.hpoint = 0;
            // 关键：light sleep 保持 PWM 输出（LEDC 电源域不关电）。
            channel.sleep_mode = sys::ledc_sleep_mode_t_LEDC_SLEEP_MODE_KEEP_ALIVE;
            // flags.output_invert 保持 0：GPIO1 高有效，不要反相。
            check(sys::ledc_channel_config(&channel))?;
        }
        log::info!(
            "backlight: LEDC GPIO{} {}Hz/9bit RC_FAST_CLK + KEEP_ALIVE",
            board::BACKLIGHT,
            PWM_FREQ_HZ
        );
        Ok(Self {
            percent: 0,
            permille: 0,
        })
    }

    /// 设置亮度百分比（0..=100，超出截断）。高有效：duty 越大越亮。
    pub fn set_percent(&mut self, percent: u8) -> Result<()> {
        self.set_permille(u16::from(percent.min(100)) * 10)
    }

    /// 设置亮度千分比（0..=1000）。防烧屏渐暗在正常亮度
    /// 5%（千分比 50）以下还要细步进，百分比粒度不够，
    /// 故渐暗路径走这里（reader-core screen_guard）。
    pub fn set_permille(&mut self, permille: u16) -> Result<()> {
        let permille = permille.min(1000);
        let percent = (permille / 10) as u8;
        let duty = DUTY_MAX * u32::from(permille) / 1000;
        unsafe {
            check(sys::ledc_set_duty(
                sys::ledc_mode_t_LEDC_LOW_SPEED_MODE,
                sys::ledc_channel_t_LEDC_CHANNEL_0,
                duty,
            ))?;
            check(sys::ledc_update_duty(
                sys::ledc_mode_t_LEDC_LOW_SPEED_MODE,
                sys::ledc_channel_t_LEDC_CHANNEL_0,
            ))?;
        }
        self.percent = percent;
        self.permille = permille;
        Ok(())
    }

    pub fn permille(&self) -> u16 {
        self.permille
    }

    pub fn percent(&self) -> u8 {
        self.percent
    }

    pub fn off(&mut self) -> Result<()> {
        self.set_percent(0)
    }
}
