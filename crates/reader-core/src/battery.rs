//! 电量估计：无电量计时的「充满后累计放电量」模型。
//!
//! 硬件口径（docs/hardware.md）：全插接薄版电芯经充放电一体板
//! 升压 5V 喂主板 P1 VIN，板上无电量计，GPIO5 电池 ADC 在
//! JST 空置时读假满电、固件必须忽略，主板又无 VBUS 感测
//! （固件感知不到 USB 插入/充电）。所以电量只能**估计**：
//! 充放电板须带充电指示灯是选购硬要求（无灯不选，见
//! docs/hardware.md），用户看指示灯判充满后在设置里点
//! 「充满重置电量」校准为 100%，固件按各状态时长 × 电流估算参数
//! 累计已消耗能量，百分比 = 1 − 累计消耗 / 可用能量。
//!
//! # 参数（集中可调，真机实测后校准）
//!
//! 电流参数取方案书 §3.1 估算区间中值（5V 侧，含常开功放
//! 静态约 13mA）：阅读亮屏约 56~79mA 取 68mA，light sleep
//! 约 30~38mA 取 34mA，deep sleep 以功放静态为主取 15mA，
//! 关机（物理断电）为 0。可用能量 = 电芯 3000mAh × 3.7V
//! × 85% 可用系数 × 85% 升压效率 = 8020mWh（5V 侧口径，
//! 与 docs/hardware.md 续航表同源；电流参数也是 5V 侧，
//! 两边必须同口径，漏乘升压效率会把续航高估约 18%）。
//! 这些都是估算，真机电流实测后只改本模块常量即可重新
//! 校准，不动调用方。
//!
//! # 误差来源（UI 必须标注「估」）
//!
//! - 电流参数是区间中值，背光档位、Wi-Fi 活动、翻页频率
//!   都会让实际电流偏离；
//! - 电芯标称容量可能虚标、随老化衰减；
//! - 关机/断电期间固件无法计时，充放电板静态电流与电芯
//!   自放电不计入；
//! - 未校准（从未点过重置）时百分比无意义，固件显示
//!   「电量 --%」占位而不是编一个数。
//!
//! # 持久化
//!
//! 累计消耗打包进单个 `u64`（一个 NVS key，与书签/设置同
//! 口径）：version 4 位 + 已校准 1 位 + 累计消耗 mWh 32 位。
//! 原始值 0 = 从未校准/无记录。固件周期落盘（建议每分钟
//! 加进睡眠前），突然断电最多丢一个落盘周期，误差方向是
//! 高估剩余电量，低电阈值留了余量。

/// 电芯标称容量（mAh）。
pub const CELL_CAPACITY_MAH: u32 = 3000;
/// 电芯标称电压（mV）。
pub const CELL_VOLTAGE_MV: u32 = 3700;
/// 可用能量系数（%）：不放到截止电压的保守折算。
pub const USABLE_PERCENT: u32 = 85;
/// 充放电一体板升压效率（%）：电芯能量折到 5V 侧的损耗。
pub const BOOST_EFFICIENCY_PERCENT: u32 = 85;
/// 可用能量（mWh，5V 侧）= 3000 × 3.7 × 85% × 85%
/// = 8019.75，四舍五入 8020。
pub const USABLE_MWH: u32 =
    (CELL_CAPACITY_MAH * CELL_VOLTAGE_MV / 1000 * USABLE_PERCENT * BOOST_EFFICIENCY_PERCENT + 5000)
        / 10000;

/// 低电提醒阈值（%）：估计剩余 ≤ 此值状态栏变色提醒充电。
pub const LOW_BATTERY_PERCENT: u8 = 20;
/// 严重低电阈值（%）：估计剩余 ≤ 此值提醒尽快充电，
/// 估计误差下实际可能已接近截止。
pub const CRITICAL_BATTERY_PERCENT: u8 = 10;

/// 固件可观测的功耗状态。关机期间固件不运行、无法计时，
/// [`PowerState::Off`] 只作模型完整性保留（电流 0）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PowerState {
    /// 阅读亮屏（CPU 降频、背光低档、偶尔翻页）。
    Active,
    /// Light sleep（屏保持画面、背光保持低亮）。
    LightSleep,
    /// 防烧屏熄屏（背光关+SLPIN，CPU 仍轮询触摸唤醒，
    /// 不是睡眠；见 screen_guard）。
    ScreenOff,
    /// Deep sleep（熄屏，功放静态为主）。
    DeepSleep,
    /// 物理断电/关机。
    Off,
}

impl PowerState {
    /// 该状态 5V 侧电流估算（mA，含常开功放静态）。
    /// 方案书 §3.1 区间中值，真机实测后校准这里。
    pub fn current_ma(self) -> u32 {
        match self {
            PowerState::Active => 68,
            PowerState::LightSleep => 34,
            // 熄屏省背光但 CPU 醒着轮询，估在 Active 与
            // LightSleep 之间偏 LightSleep，真机实测后校准。
            PowerState::ScreenOff => 38,
            PowerState::DeepSleep => 15,
            PowerState::Off => 0,
        }
    }
}

/// 电量估计器：累计已消耗能量（µWh 整数累加，避免浮点
/// 与小步长截断；落盘打包时折算 mWh）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BatteryEstimate {
    /// 是否已校准（用户点过「充满重置电量」）。
    /// 未校准时百分比无意义，UI 显示占位。
    calibrated: bool,
    /// 自校准以来累计消耗（µWh）。
    consumed_uwh: u64,
}

impl BatteryEstimate {
    /// 打包版本（bits 63..=60），0 永不产生。
    pub const VERSION: u64 = 1;

    /// 未校准的初始状态（百分比显示占位）。
    pub fn uncalibrated() -> Self {
        Self::default()
    }

    /// 用户确认已充满：累计清零、标记已校准（100%）。
    pub fn reset_full(&mut self) {
        self.calibrated = true;
        self.consumed_uwh = 0;
    }

    pub fn is_calibrated(&self) -> bool {
        self.calibrated
    }

    /// 累计消耗（mWh，落盘/日志口径）。
    pub fn consumed_mwh(&self) -> u32 {
        (self.consumed_uwh / 1000).min(u64::from(u32::MAX)) as u32
    }

    /// 按状态时长累计消耗。未校准时不累计——没有校准
    /// 起点，累计值无法换算百分比，记了也是假数。
    pub fn accumulate(&mut self, state: PowerState, secs: u64) {
        self.accumulate_ms(state, secs.saturating_mul(1000));
    }

    /// 毫秒粒度累计（固件主循环 tick 用，避免整秒截断
    /// 把短 tick 的消耗全丢掉）。
    pub fn accumulate_ms(&mut self, state: PowerState, ms: u64) {
        if !self.calibrated || ms == 0 {
            return;
        }
        // µWh = mA × 5000mV × ms / 3_600_000（5V 侧能量）。
        let uwh = u64::from(state.current_ma()) * 5000 * ms / 3_600_000;
        self.consumed_uwh = self.consumed_uwh.saturating_add(uwh);
    }

    /// 估计剩余百分比 0..=100。未校准返回 `None`
    /// （UI 显示「电量 --%」占位，不编数）。
    pub fn percent(&self) -> Option<u8> {
        if !self.calibrated {
            return None;
        }
        let usable_uwh = u64::from(USABLE_MWH) * 1000;
        if self.consumed_uwh >= usable_uwh {
            return Some(0);
        }
        let remaining = usable_uwh - self.consumed_uwh;
        // 四舍五入：刚校准的几秒消耗不该立刻掉到 99%。
        Some(((remaining * 100 + usable_uwh / 2) / usable_uwh).min(100) as u8)
    }

    /// 是否低电（估计 ≤ [`LOW_BATTERY_PERCENT`]）。
    /// 未校准不提醒——不知道电量时不吓唬用户。
    pub fn is_low(&self) -> bool {
        self.percent().is_some_and(|p| p <= LOW_BATTERY_PERCENT)
    }

    /// 是否严重低电（估计 ≤ [`CRITICAL_BATTERY_PERCENT`]）。
    pub fn is_critical(&self) -> bool {
        self.percent()
            .is_some_and(|p| p <= CRITICAL_BATTERY_PERCENT)
    }

    /// 打包进单个 `u64`（一个 NVS key）。未校准打包为 0
    /// （= 无记录），校准后永不为 0。
    pub fn pack(&self) -> u64 {
        if !self.calibrated {
            return 0;
        }
        (Self::VERSION << 60) | (1u64 << 59) | u64::from(self.consumed_mwh())
    }

    /// 解包。`0`/未知版本 = 未校准（固件显示占位，
    /// 等用户充满后手动重置校准）。
    pub fn unpack(raw: u64) -> Self {
        if raw >> 60 != Self::VERSION || raw & (1 << 59) == 0 {
            return Self::uncalibrated();
        }
        Self {
            calibrated: true,
            consumed_uwh: u64::from(raw as u32) * 1000,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_energy_matches_scheme() {
        // 3000mAh × 3.7V = 11.1Wh，可用 85% × 升压 85%
        // = 8019.75mWh，四舍五入 8020（5V 侧口径）。
        assert_eq!(USABLE_MWH, 8020);
    }

    #[test]
    fn uncalibrated_shows_no_percent_and_does_not_accumulate() {
        let mut est = BatteryEstimate::uncalibrated();
        assert_eq!(est.percent(), None);
        assert!(!est.is_low());
        est.accumulate(PowerState::Active, 3600);
        assert_eq!(est.consumed_mwh(), 0, "未校准不累计");
        assert_eq!(est.pack(), 0);
        assert_eq!(BatteryEstimate::unpack(0), est);
    }

    #[test]
    fn reset_full_calibrates_to_100() {
        let mut est = BatteryEstimate::uncalibrated();
        est.reset_full();
        assert!(est.is_calibrated());
        assert_eq!(est.percent(), Some(100));
        assert_ne!(est.pack(), 0);
    }

    #[test]
    fn active_reading_drains_at_scheme_rate() {
        // 阅读中值 68mA@5V = 340mW，8020mWh 约 23.6 小时
        // （方案书保守口径 20~29h 区间内）；light sleep
        // 中值 34mA@5V = 170mW，约 47.2 小时（42~53h 内）。
        // 十分位四舍五入：(8020×10 + 功率/2) / 功率。
        let active_mw = PowerState::Active.current_ma() * 5;
        assert_eq!((USABLE_MWH * 10 + active_mw / 2) / active_mw, 236, "23.6h");
        let light_mw = PowerState::LightSleep.current_ma() * 5;
        assert_eq!((USABLE_MWH * 10 + light_mw / 2) / light_mw, 472, "47.2h");
        let mut est = BatteryEstimate::uncalibrated();
        est.reset_full();
        est.accumulate(PowerState::Active, 3600);
        assert_eq!(est.consumed_mwh(), 340);
        assert_eq!(est.percent(), Some(96));
        est.accumulate(PowerState::Active, 3600 * 21);
        assert_eq!(est.percent(), Some(7), "剩余 540/8020 ≈ 6.7% 四舍五入");
    }

    #[test]
    fn sleep_states_drain_slower_and_off_is_free() {
        let mut est = BatteryEstimate::uncalibrated();
        est.reset_full();
        est.accumulate(PowerState::LightSleep, 3600);
        assert_eq!(est.consumed_mwh(), 170, "34mA@5V = 170mW");
        est.accumulate(PowerState::DeepSleep, 3600);
        assert_eq!(est.consumed_mwh(), 170 + 75, "15mA@5V = 75mW");
        est.accumulate(PowerState::Off, 3600 * 24);
        assert_eq!(est.consumed_mwh(), 245, "关机不计");
    }

    #[test]
    fn percent_clamps_at_zero_and_low_thresholds() {
        let mut est = BatteryEstimate::uncalibrated();
        est.reset_full();
        // 消耗到约 85%：剩余约 15%，低电但不严重。
        est.accumulate(PowerState::Active, 3600 * 23);
        let p = est.percent().unwrap();
        assert!(p <= LOW_BATTERY_PERCENT, "p={p}");
        assert!(est.is_low());
        // 继续耗尽：钳到 0 不下溢，严重低电。
        est.accumulate(PowerState::Active, 3600 * 100);
        assert_eq!(est.percent(), Some(0));
        assert!(est.is_critical());
    }

    #[test]
    fn pack_unpack_round_trip_and_bad_values() {
        let mut est = BatteryEstimate::uncalibrated();
        est.reset_full();
        est.accumulate(PowerState::Active, 3600 * 5);
        let restored = BatteryEstimate::unpack(est.pack());
        assert!(restored.is_calibrated());
        assert_eq!(restored.consumed_mwh(), est.consumed_mwh());
        assert_eq!(restored.percent(), est.percent());
        // 未知版本/校准位缺失都回退未校准，不编百分比。
        assert_eq!(BatteryEstimate::unpack(2 << 60).percent(), None);
        assert_eq!(BatteryEstimate::unpack(1 << 60).percent(), None);
    }

    #[test]
    fn recalibration_clears_accumulated() {
        let mut est = BatteryEstimate::uncalibrated();
        est.reset_full();
        est.accumulate(PowerState::Active, 3600 * 10);
        assert!(est.percent().unwrap() < 100);
        est.reset_full();
        assert_eq!(est.percent(), Some(100));
        assert_eq!(est.consumed_mwh(), 0);
    }
}
