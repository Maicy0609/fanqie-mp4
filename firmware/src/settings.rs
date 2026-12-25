//! NVS 设置项：PIN hash、唤醒目标、锁屏冷却状态（锁屏/主屏
//! 导航已接线，见 main 的 Nav/PinGate 编排）。
//!
//! 与 bookmark 共用 "reader" 命名空间、不同 key。书签的单 u64
//! 原子性不受影响；设置项各自独立，唯一需要原子的一对
//! （错误计数 + 冷却截止）打包进单个 u64，见 pin_lock。
//!
//! ## 预留 key 一览
//!
//! | key | 类型 | 含义 |
//! |---|---|---|
//! | `bookmark` | u64 | 书签（bookmark 模块）|
//! | `pin_hash` | u64 | 四位数 PIN 的 hash，**只存 hash 不存明文** |
//! | `wake_tgt` | u8 | 深睡唤醒目标：0=回阅读页（默认）1=回锁屏 |
//! | `pin_lock` | u64 | reader-core `LockoutState` 打包（错误计数 + 冷却剩余 ms）|
//! | `pwr_secs` | u64 | 早期预留的累计通电秒数（现不再需要，见下）|
//! | `settings` | u64 | reader-core `Settings` 打包（背光/字号/Wi-Fi 扫描时长等）|
//! | `wifi_cred` | blob | Wi-Fi 凭据明文（wifi 模块，理由见其模块头）|
//! | `sync_srv` | blob | 同步服务器地址（wifi 模块）|
//! | `batt_est` | u64 | 电量估计打包（reader-core `BatteryEstimate`，充满校准后累计消耗；0=未校准）|
//!
//! 同步 Bearer token 不占 NVS key：硬编码在 sync 模块
//! `SYNC_TOKEN` 常量（Maicy 2026-12-25 定，自用不对外）；
//! 旧版本若留有 `sync_tok` 记录，固件不再读取、直接忽略。
//!
//! `settings` 打包与上面几个独立 key 并存：PIN 是否设置以
//! pin_hash 能否解包为 `PinCredential` 为准、唤醒目标以
//! wake_tgt 为准（独立 key 是真相源）；打包里的
//! pin_enabled/wake_target 是镜像，main 启动时按真相源同步、
//! 设置页变更时两边一起写，避免将来只读打包的路径读到旧值。
//! 打包还承载 Wi-Fi 扫描时长（默认 30 秒）与深色模式。
//!
//! ## PIN 口径（Maicy 定）
//!
//! - 四位数 PIN，数字键盘输入（复用 only-number 逻辑），
//!   PIN 设置在设置页；输错抖动/清空，输对进主屏；
//! - 只校验 hash、只存 hash，不存明文，**不做真加密**——
//!   四位数空间本来就可穷举，这是防误触/防随手翻的锁屏，
//!   不是安全边界，文档与 UI 都不要把它宣传成加密保护；
//! - hash 算法与校验纯逻辑在 reader-core，固件只负责把
//!   reader-core 算出的 u64 hash 存取 NVS，不自创算法。
//!
//! ## 锁屏冷却（模仿 iPhone，Maicy 定）
//!
//! - 输错 3 次起锁：冷却 1min → 再错 5min → 再错 10min 封顶
//!   （阶梯与判定纯逻辑在 reader-core pin，固件注入单调时钟）；
//! - 冷却期键盘置灰禁用 + 倒计时显示；
//! - **错误计数与冷却状态存 NVS，重启不能绕过**：每次输错
//!   立即落盘 pin_lock，启动时先读它再决定锁屏是否在冷却；
//! - 无可靠 RTC：冷却按**累计通电时间**计时，不是墙钟。
//!   实现上存「剩余毫秒」而非截止时刻（reader-core
//!   `LockoutState` 打包），开机时以本机单调时钟重新锚定，
//!   所以断电期间冷却不推进（拔线等 10 分钟回来仍要等剩余
//!   冷却，这是防绕过的一面）；锁屏冷却期间 main 每秒把剩余
//!   时间落盘一次，突然断电最多丢 1 秒、冷却只会变长不会
//!   变短，方向是安全的。`pwr_secs` key 是早期预留、现已
//!   不再需要，保留读取兼容旧数据，不再写入新语义。
//! - 固件职责：NVS 持久化 + 单调时钟供给（开机后毫秒数），
//!   冷却判定（还剩几秒、是否禁用键盘）在 reader-core。

use core::ffi::CStr;

use esp_idf_svc::sys;

use crate::util::{check, Result};

const NAMESPACE: &CStr = c"reader";
pub const KEY_PIN_HASH: &CStr = c"pin_hash";
pub const KEY_WAKE_TARGET: &CStr = c"wake_tgt";
pub const KEY_PIN_LOCK: &CStr = c"pin_lock";
pub const KEY_POWERED_SECS: &CStr = c"pwr_secs";
/// reader-core Settings 打包（见模块头过渡说明）。
pub const KEY_SETTINGS_PACK: &CStr = c"settings";
/// 电量估计打包（reader-core `BatteryEstimate::pack`）。
pub const KEY_BATTERY_ESTIMATE: &CStr = c"batt_est";

/// 深睡唤醒回哪一页（设置项，默认回阅读页）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum WakeTarget {
    #[default]
    ReadingPage,
    LockScreen,
}

impl WakeTarget {
    fn from_u8(v: u8) -> Self {
        match v {
            1 => WakeTarget::LockScreen,
            _ => WakeTarget::ReadingPage,
        }
    }
    fn to_u8(self) -> u8 {
        match self {
            WakeTarget::ReadingPage => 0,
            WakeTarget::LockScreen => 1,
        }
    }
    /// 换算成 reader-core 的唤醒目标（Nav::wake_from_deep_sleep 用）。
    pub fn to_core(self) -> reader_core::WakeTarget {
        match self {
            WakeTarget::ReadingPage => reader_core::WakeTarget::Reader,
            WakeTarget::LockScreen => reader_core::WakeTarget::LockScreen,
        }
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Settings {
    /// PIN 凭证打包值（reader-core `PinCredential::pack`）。
    /// None 或解包失败 = 未设置 PIN（默认）：开机跳过锁屏直达
    /// 主屏，PIN 在设置页设置后才启用。
    pub pin_hash: Option<u64>,
    pub wake_target: WakeTarget,
    /// 锁屏冷却状态（错误计数 + 剩余冷却），reader-core 打包。
    pub pin_lock: reader_core::LockoutState,
    pub powered_secs_total: u64,
    /// reader-core 打包设置：Wi-Fi 扫描时长（默认 30 秒）、
    /// 阅读字号档位、深色模式、home_back_locks，以及
    /// pin_enabled/wake_target
    /// 镜像（真相源是独立 key，见模块头）。
    pub packed: reader_core::Settings,
    /// 电量估计（无电量计，充满校准后累计放电量模型，
    /// reader-core battery）。未校准时状态栏显示占位。
    pub battery: reader_core::BatteryEstimate,
}

/// 读全部设置。任何一项缺失/失败都用默认值兜底，不阻塞开机；
/// 但 pin_lock 读取失败要打 error——它丢了等于冷却可被绕过，
/// 日志里必须能看出来（骨架阶段不做更强恢复）。
pub fn load() -> Settings {
    let mut s = Settings::default();
    match get_u64(KEY_PIN_HASH) {
        Ok(v) => s.pin_hash = v,
        Err(e) => log::warn!("settings pin_hash load failed: {e:?}"),
    }
    match get_u8(KEY_WAKE_TARGET) {
        Ok(Some(v)) => s.wake_target = WakeTarget::from_u8(v),
        Ok(None) => {}
        Err(e) => log::warn!("settings wake_tgt load failed: {e:?}"),
    }
    match get_u64(KEY_PIN_LOCK) {
        Ok(Some(v)) => s.pin_lock = reader_core::LockoutState::unpack(v),
        Ok(None) => {}
        Err(e) => log::error!("settings pin_lock load failed: {e:?} (cooldown state lost!)"),
    }
    match get_u64(KEY_POWERED_SECS) {
        Ok(Some(v)) => s.powered_secs_total = v,
        Ok(None) => {}
        Err(e) => log::warn!("settings pwr_secs load failed: {e:?}"),
    }
    // 打包设置：无记录/版本不认识都回退默认（含扫描时长
    // 30 秒），不阻塞开机。旧数据扫描时长段为 0 时 reader-core
    // 解包自动回退默认，见其 settings 模块。
    match get_u64(KEY_SETTINGS_PACK) {
        Ok(Some(raw)) => {
            s.packed = reader_core::Settings::unpack(raw).unwrap_or_default();
        }
        Ok(None) => {}
        Err(e) => log::warn!("settings pack load failed: {e:?} (using defaults)"),
    }
    match get_u64(KEY_BATTERY_ESTIMATE) {
        Ok(Some(raw)) => s.battery = reader_core::BatteryEstimate::unpack(raw),
        Ok(None) => {}
        Err(e) => log::warn!("settings batt_est load failed: {e:?} (uncalibrated)"),
    }
    log::info!(
        "settings: pin_set={} wake_target={:?} pin_fails={} cooldown_remaining_ms={} powered_secs={} wifi_scan_timeout={}s font_size={}px dark_mode={} battery_est={:?}",
        s.pin_hash
            .and_then(reader_core::PinCredential::unpack)
            .is_some(),
        s.wake_target,
        s.pin_lock.failures,
        s.pin_lock.remaining_ms,
        s.powered_secs_total,
        s.packed.wifi_scan_timeout_secs,
        s.packed.font_px(),
        s.packed.dark_mode,
        s.battery.percent()
    );
    s
}

/// 保存 reader-core 打包设置（设置页改扫描时长档位后调用）。
/// 打包在 reader-core 完成（档位钳制也在那边），固件只落盘。
pub fn save_packed(packed: &reader_core::Settings) -> Result<()> {
    set_u64(KEY_SETTINGS_PACK, packed.pack())
}

pub fn save_pin_hash(hash: u64) -> Result<()> {
    set_u64(KEY_PIN_HASH, hash)
}

/// 关闭 PIN：擦掉 pin_hash key（不留 0 值占位，免得将来读到
/// 「有记录但解包失败」还要分辨是关闭还是损坏）。
pub fn clear_pin_hash() -> Result<()> {
    erase_key(KEY_PIN_HASH)
}

pub fn save_wake_target(target: WakeTarget) -> Result<()> {
    set_u8(KEY_WAKE_TARGET, target.to_u8())
}

/// 输错/输对后立即调用落盘，冷却期间每秒再落一次剩余时间；
/// 重启不能绕过冷却靠这一步。
pub fn save_pin_lock(state: reader_core::LockoutState) -> Result<()> {
    set_u64(KEY_PIN_LOCK, state.pack())
}

/// 周期落盘累计通电秒（建议每分钟 + 进睡眠前）。
pub fn save_powered_secs(total: u64) -> Result<()> {
    set_u64(KEY_POWERED_SECS, total)
}

/// 落盘电量估计（校准重置后立即、运行中每分钟、进睡眠前）。
/// 突然断电最多丢一个落盘周期，误差方向是高估剩余电量。
pub fn save_battery(estimate: &reader_core::BatteryEstimate) -> Result<()> {
    set_u64(KEY_BATTERY_ESTIMATE, estimate.pack())
}

fn get_u64(key: &CStr) -> Result<Option<u64>> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        let ret = sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READONLY,
            &mut handle,
        );
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;
        let mut value: u64 = 0;
        let ret = sys::nvs_get_u64(handle, key.as_ptr(), &mut value);
        sys::nvs_close(handle);
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;
        Ok(Some(value))
    }
}

fn get_u8(key: &CStr) -> Result<Option<u8>> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        let ret = sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READONLY,
            &mut handle,
        );
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;
        let mut value: u8 = 0;
        let ret = sys::nvs_get_u8(handle, key.as_ptr(), &mut value);
        sys::nvs_close(handle);
        if ret == sys::ESP_ERR_NVS_NOT_FOUND {
            return Ok(None);
        }
        check(ret)?;
        Ok(Some(value))
    }
}

fn set_u64(key: &CStr, value: u64) -> Result<()> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        check(sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        ))?;
        let ret = sys::nvs_set_u64(handle, key.as_ptr(), value);
        if ret != sys::ESP_OK {
            sys::nvs_close(handle);
            return check(ret);
        }
        let ret = sys::nvs_commit(handle);
        sys::nvs_close(handle);
        check(ret)
    }
}

fn set_u8(key: &CStr, value: u8) -> Result<()> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        check(sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        ))?;
        let ret = sys::nvs_set_u8(handle, key.as_ptr(), value);
        if ret != sys::ESP_OK {
            sys::nvs_close(handle);
            return check(ret);
        }
        let ret = sys::nvs_commit(handle);
        sys::nvs_close(handle);
        check(ret)
    }
}

fn erase_key(key: &CStr) -> Result<()> {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        check(sys::nvs_open(
            NAMESPACE.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        ))?;
        let ret = sys::nvs_erase_key(handle, key.as_ptr());
        if ret != sys::ESP_OK && ret != sys::ESP_ERR_NVS_NOT_FOUND {
            sys::nvs_close(handle);
            return check(ret);
        }
        let ret = sys::nvs_commit(handle);
        sys::nvs_close(handle);
        check(ret)
    }
}
