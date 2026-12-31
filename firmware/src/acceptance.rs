//! 硬件验收模式（`--features acceptance`，docs/acceptance.md）。
//!
//! 定位：到货验收专用固件形态，不是阅读器功能。开机不进阅读器
//! UI、不挂 TF、不连 Wi-Fi、不读写书签/设置（只在 NVS 独立
//! `accept` 命名空间记开机计数/复位原因/上次运行时长），串口
//! 菜单 + 自动心跳/ADC/INT 计数日志，配合万用表与 USB 电流表
//! 人工记录。验收完刷回正常固件（不带 acceptance feature）。
//!
//! ## feature 组合（与 qemu 的关系）
//!
//! - `acceptance` 单独：真机验收。INT 是 GPIO3 真中断计数、
//!   ADC 是 GPIO5 真原始读数、背光是真 LEDC、睡眠是真
//!   light/deep sleep。
//! - `acceptance,qemu`：QEMU 模拟验证菜单/计数/状态切换逻辑。
//!   显示走虚拟 RGB 面板、背光空操作、ADC 无模型（打印 stub）、
//!   睡眠只模拟延时不真睡、INT 边沿由串口注入 `n`/`p`/`m`/
//!   `t x y` 合成计数。**数值全是假的，不能当硬件证据**；
//!   且 qemu 构建绝不能烧真机（docs/qemu.md）。
//! - 两者都不开：正常阅读器，本模块不编译。
//!
//! 不做独立 bin 的原因：验收要复用 display/backlight/touch/
//! power 的真机路径，独立 bin 等于把初始化再写一份、两边漂移；
//! feature 开关在 main 入口分流，阅读器路径一行不改。
//!
//! ## 自动跑（上电即开始，不需要先发命令）
//!
//! - **I2C 扫描定身份**（验收第 0 项）：触摸初始化之前先
//!   独占总线扫一遍——触摸 RST 脉冲（新板 GPIO48 低
//!   20ms→高→等 300ms）→ I2C0（SDA/SCL 取 board 常量，
//!   新板 38/39）遍历 0x08..=0x77 probe（IDF
//!   `i2c_master_probe` 内部固定 100kHz）→ 打印应答地址
//!   与 0x55/0x18/0x3B 判定结论 → 删总线再初始化触摸，
//!   不与触摸驱动抢引脚/端口。结论进心跳行（`i2c=...`），
//!   串口监视开晚了也能看到。菜单 `i2cscan` 可重扫
//!   （先放掉触摸、扫完恢复）。判定口径见
//!   docs/acceptance.md 第 0 项：0x55+0x18 = ES3C35P
//!   同款成立；0x3B = Guition 系，引脚表作废。
//!   注意构建必须带 `board-jc4832` feature 引脚才是
//!   38/39/48，不带扫的是旧板 4/8、结论无意义——
//!   扫描日志头会打印板名与引脚，核对后再信结论。
//!   USB-Serial-JTAG 是副控制台（只输出），开机自动扫
//!   就是为了一根 USB 线看日志定身份；菜单命令输入仍
//!   走 UART0（GPIO43/44）。
//!
//! - 启动横幅：复位原因（esp_reset_reason）、唤醒原因、开机
//!   计数、上次运行时长——IP5306 长时间供电是否断电，靠心跳
//!   不中断 + 下次开机 boot_count/复位原因对照判定（验收第
//!   1/4 项）。上次运行时长每 5 分钟落盘一次，突然断电最多
//!   少记 5 分钟。
//! - 心跳日志默认每 10s 一行（`hb <secs>` 可改）：开机时长、
//!   INT 边沿总数、ADC 原始值、背光档位、当前状态。
//! - GPIO5 ADC 原始读数默认每 2s 打印（`adc off` 关）。
//!   **这是 board::BATTERY_ADC_FAKE「固件必须忽略」规则的唯一
//!   例外**：只为验收看 BAT 节点假满电的原始值/是否饱和，
//!   绝不换算成电量百分比、绝不进阅读器路径。未校准，
//!   电压估算只作量级参考，判定以万用表为准。
//! - GPIO3 INT 下降沿中断计数，变化时打日志（节流合并）；
//!   触摸坐标走 I2C 轮询顺带打印。INT 计数与 I2C 触摸驱动
//!   解耦（Touch::new_i2c_only）：I2C 初始化失败也不挡 INT
//!   验收（验收第 3 项的核心就是 INT 本身）。
//! - 屏幕常显验收状态页（开机时长/计数/档位），黑屏时以串口
//!   日志为准（AXS15231B init 表未填时预期黑屏，docs/flashing.md）。
//!
//! ## 串口菜单（UART0，P1 GPIO43/44，115200，每行一条）
//!
//! 见 print_help()。状态切换命令（read/off/light/deep/bl）
//! 是给外接电流表人工读数用的：切到目标状态后固件保持该
//! 状态并持续打心跳（睡眠期间心跳暂停、唤醒后恢复并报告
//! 睡了多久），读数记进 docs/acceptance.md 的记录表。
//!
//! 安全边界：deep sleep 默认带定时唤醒兜底（不会睡死到只能
//! 拔线）；`deep <secs> int` 额外开 GPIO3 EXT1 唤醒测 INT
//! 能否唤醒，定时兜底仍在。深睡不用 BOOT 唤醒（power 模块
//! 硬约束）。本模块不发 Sleep In、不进 Deep Standby。

use std::io::Read;
use std::sync::mpsc::{channel, Receiver};
use std::time::{Duration, Instant};

use esp_idf_svc::sys;

#[cfg(not(feature = "qemu"))]
use esp_idf_svc::hal::gpio::{AnyInputPin, InterruptType, PinDriver, Pull};
#[cfg(not(feature = "qemu"))]
use esp_idf_svc::hal::peripherals::Peripherals;

use crate::board;
use crate::power;
use crate::util::{check, Result};

/// 背光类型：真机真 LEDC，QEMU 空操作替身（接口同形）。
#[cfg(feature = "qemu")]
type Bl = crate::qemu::QemuBacklight;
#[cfg(not(feature = "qemu"))]
type Bl = crate::backlight::Backlight;

/// INT 下降沿累计。真机由 GPIO3 ISR 加一（只做原子计数，
/// 不碰 I2C/日志）；QEMU 无 INT 模型，由串口注入点按合成
/// 加一并在日志里标 simulated。`int reset` 清零。
static INT_EDGES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn int_edges() -> u32 {
    INT_EDGES.load(core::sync::atomic::Ordering::Relaxed)
}

/// 背光循环档位（验收第 5 项电流 + 低亮闪烁目视）。
const BL_CYCLE: [u8; 5] = [0, 5, 20, 50, 100];
const BL_CYCLE_STEP: Duration = Duration::from_secs(3);
/// 上次运行时长落盘间隔：断电判定精度与 NVS 磨损的折中。
const UPTIME_PERSIST_EVERY: Duration = Duration::from_secs(300);

/// I2C 扫描结果（开机自动扫 + 菜单重扫共用）。
struct ScanResult {
    /// 应答地址（升序）。
    found: Vec<u8>,
    /// 判定结论短语（心跳/屏幕显示用）。
    verdict: &'static str,
}

impl ScanResult {
    fn summary(&self) -> String {
        if self.found.is_empty() {
            format!("none({})", self.verdict)
        } else {
            let addrs: Vec<String> = self.found.iter().map(|a| format!("{a:#04x}")).collect();
            format!("{}({})", addrs.join(","), self.verdict)
        }
    }
}

/// 触摸槽位类型：真机持有 Touch（new_i2c_only 无引脚
/// 借用，'static 可用），QEMU 无触摸用 unit 占位，让
/// 命令处理签名两边同形。i2cscan 重扫时先把槽位置空
/// 放掉总线，扫完再恢复，避免两条总线抢同一组引脚。
#[cfg(feature = "qemu")]
type TouchSlot = ();
#[cfg(not(feature = "qemu"))]
type TouchSlot = Option<crate::touch::Touch<'static>>;

struct State {
    start: Instant,
    boot_count: u32,
    reset_name: &'static str,
    wake_name: &'static str,
    /// 当前状态名（心跳/屏幕显示，电流记录表对行用）。
    mode: &'static str,
    hb_every: Duration,
    adc_every: Option<Duration>,
    bl_cycle: Option<(usize, Instant)>,
    /// 真机串口模拟点按计数（与真 INT 边沿分开，不冒充）。
    sim_taps: u32,
    last_tap: Option<(u16, u16)>,
    last_cmd: String,
    adc_last: Option<i32>,
    i2c_scan: Option<ScanResult>,
}

impl State {
    fn uptime_s(&self) -> u64 {
        self.start.elapsed().as_secs()
    }
}

/// 验收模式入口，永不返回。main 在日志初始化后、阅读器
/// 任何初始化之前分流到这里。
pub fn run() -> ! {
    let start = Instant::now();
    let reset_raw = unsafe { sys::esp_reset_reason() };
    let reset_name = reset_reason_name(reset_raw);
    let wake_name = wake_cause_name();
    log::info!("==================================================");
    log::info!(
        "ACCEPTANCE MODE (feature=acceptance{}) - not the reader firmware",
        if cfg!(feature = "qemu") {
            ",qemu STUB values are fake"
        } else {
            ""
        }
    );
    log::info!(
        "boot: reset_reason={reset_name} ({}) wake_cause={wake_name}",
        reset_raw as u32
    );
    if reset_name == "BROWNOUT" {
        log::warn!("boot: BROWNOUT reset - supply voltage collapsed, check power chain first");
    }
    if reset_name == "POWERON" {
        log::info!(
            "boot: POWERON - if this was not a deliberate power cycle, \
             the supply cut out (IP5306 / battery pack check, acceptance item 1/4)"
        );
    }

    if let Err(e) = power::configure_pm() {
        log::warn!("accept: PM configure failed: {e:?} (continuing)");
    }

    // NVS 只记 accept 命名空间的开机账，不碰 reader 书签/设置。
    let (boot_count, prev_uptime_s, prev_reset) = match crate::bookmark::init_nvs() {
        Ok(()) => nvs_boot_record(reset_raw as u32),
        Err(e) => {
            log::error!("accept: NVS init failed: {e:?} (boot record unavailable)");
            (0, 0, 0)
        }
    };
    log::info!(
        "boot: boot_count={boot_count} prev_uptime_s={prev_uptime_s} prev_reset_reason={}",
        reset_reason_name(prev_reset as sys::esp_reset_reason_t)
    );

    // --- 外设：失败只打日志降级，验收模式不许开机就死 ---
    #[cfg(not(feature = "qemu"))]
    let peripherals = Peripherals::take().expect("peripherals already taken");

    // INT 计数先装（验收核心项），I2C 触摸失败不挡它。
    #[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
    let int_pin = AnyInputPin::from(peripherals.pins.gpio3);
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    let int_pin = AnyInputPin::from(peripherals.pins.gpio47);
    #[cfg(not(feature = "qemu"))]
    let _int_pin = match install_int_counter(int_pin) {
        Ok(pin) => {
            log::info!(
                "accept: INT GPIO{} input+pullup neg-edge counter installed",
                board::TOUCH_INT
            );
            Some(pin)
        }
        Err(e) => {
            log::error!("accept: INT counter install failed: {e:?}");
            None
        }
    };
    // I2C 扫描定身份必须在触摸初始化之前独占总线跑：
    // 触摸驱动建好总线后再扫会两条总线抢同一组引脚；
    // 且身份不对时触摸初始化本身会失败，扫描不能依赖它。
    #[cfg(not(feature = "qemu"))]
    let boot_scan = Some(i2c_scan());
    #[cfg(feature = "qemu")]
    let boot_scan: Option<ScanResult> = None;

    #[cfg(not(feature = "qemu"))]
    let mut touch: TouchSlot = match crate::touch::Touch::new_i2c_only() {
        Ok(t) => Some(t),
        Err(e) => {
            log::error!("accept: touch I2C init failed: {e:?} (INT counting continues)");
            None
        }
    };
    #[cfg(feature = "qemu")]
    let mut touch: TouchSlot = ();

    let mut display = match crate::display::Display::new(crate::font::Fonts::load()) {
        Ok(d) => Some(d),
        Err(e) => {
            log::error!("accept: display init failed: {e:?} (serial only)");
            None
        }
    };
    let mut backlight = match Bl::new() {
        Ok(mut bl) => {
            // 阅读态默认档（方案书保守口径 5%）：电流记录的
            // 基线状态先定在这里，bl 命令再逐档改。
            if let Err(e) = bl.set_percent(crate::backlight::DEFAULT_PERCENT) {
                log::error!("accept: backlight set failed: {e:?}");
            }
            Some(bl)
        }
        Err(e) => {
            log::error!("accept: backlight init failed: {e:?}");
            None
        }
    };

    #[cfg(feature = "qemu")]
    let adc: Option<Adc> = None;
    #[cfg(not(feature = "qemu"))]
    let adc = match Adc::new() {
        Ok(a) => {
            log::info!(
                "accept: ADC GPIO{} (ADC1 CH4, 12dB atten, 12bit) raw readout on",
                board::BATTERY_ADC_FAKE
            );
            Some(a)
        }
        Err(e) => {
            log::error!("accept: ADC init failed: {e:?}");
            None
        }
    };

    let cmd_rx = spawn_serial_reader();
    print_help();

    let mut st = State {
        start,
        boot_count,
        reset_name,
        wake_name,
        mode: "read",
        hb_every: Duration::from_secs(10),
        adc_every: Some(Duration::from_secs(2)),
        bl_cycle: None,
        sim_taps: 0,
        last_tap: None,
        last_cmd: String::new(),
        adc_last: None,
        i2c_scan: boot_scan,
    };
    log_status(&st, backlight.as_ref(), "ready");
    render(&mut display, &st, backlight.as_ref());

    let mut last_hb = Instant::now();
    let mut last_adc = Instant::now() - Duration::from_secs(10);
    let mut last_render = Instant::now();
    let mut last_persist = Instant::now();
    let mut last_int_reported = int_edges();
    let mut last_int_log = Instant::now();
    #[cfg(not(feature = "qemu"))]
    let mut last_touch_log = Instant::now() - Duration::from_secs(10);

    loop {
        // --- 串口命令 ---
        while let Ok(line) = cmd_rx.try_recv() {
            handle_command(
                line.trim(),
                &mut st,
                &mut display,
                &mut backlight,
                &adc,
                &mut touch,
            );
            // 心跳不因发命令而推迟：长时间不断电验证要的是
            // 固定周期证据链，命令频繁时也不能把心跳饿死。
            render(&mut display, &st, backlight.as_ref());
            last_render = Instant::now();
        }

        // --- INT 边沿变化（节流合并：一次按压 20~30 脉冲，
        // 逐个打日志会刷屏；500ms 汇总一行，计数不丢）---
        let edges = int_edges();
        if edges != last_int_reported && last_int_log.elapsed() >= Duration::from_millis(500) {
            log::info!(
                "accept int: edges={edges} (+{}) level={} uptime_s={}",
                edges.wrapping_sub(last_int_reported),
                int_level_name(),
                st.uptime_s()
            );
            last_int_reported = edges;
            last_int_log = Instant::now();
        }

        // --- 触摸坐标（真机 I2C 轮询；QEMU 靠注入命令）---
        #[cfg(not(feature = "qemu"))]
        if let Some(t) = touch.as_mut() {
            match t.poll() {
                Ok(Some(p)) => {
                    st.last_tap = Some((p.x, p.y));
                    // 按住时 poll 每 20ms 返回一点，日志节流
                    // 到 500ms 一行，坐标/计数不丢、串口不刷屏。
                    if last_touch_log.elapsed() >= Duration::from_millis(500) {
                        last_touch_log = Instant::now();
                        log::info!(
                            "accept touch: x={} y={} strength={} int_edges={}",
                            p.x,
                            p.y,
                            p.strength,
                            int_edges()
                        );
                    }
                }
                Ok(None) => {}
                Err(e) => log::warn!("accept touch poll failed: {e:?}"),
            }
        }

        // --- ADC 周期打印 ---
        if let Some(every) = st.adc_every {
            if last_adc.elapsed() >= every {
                last_adc = Instant::now();
                #[cfg(not(feature = "qemu"))]
                {
                    st.adc_last = adc.as_ref().and_then(|a| match a.read_raw() {
                        Ok(raw) => Some(raw),
                        Err(e) => {
                            log::warn!("accept adc read failed: {e:?}");
                            None
                        }
                    });
                }
                log_adc(&st);
            }
        }

        // --- 背光循环档位 ---
        if let Some((idx, since)) = st.bl_cycle {
            if since.elapsed() >= BL_CYCLE_STEP {
                let next = (idx + 1) % BL_CYCLE.len();
                set_backlight(&mut backlight, BL_CYCLE[next]);
                log::info!(
                    "accept bl cycle: {}% (step {}/{}) - record current now",
                    BL_CYCLE[next],
                    next + 1,
                    BL_CYCLE.len()
                );
                st.bl_cycle = Some((next, Instant::now()));
                render(&mut display, &st, backlight.as_ref());
            }
        }

        // --- 心跳：IP5306 长时间不断电的证据链 ---
        if last_hb.elapsed() >= st.hb_every {
            last_hb = Instant::now();
            log_status(&st, backlight.as_ref(), "heartbeat");
        }
        if last_persist.elapsed() >= UPTIME_PERSIST_EVERY {
            last_persist = Instant::now();
            nvs_persist_uptime(st.uptime_s());
        }

        // --- 屏幕 1s 刷新（开机时长常显，拍照记录用）---
        if last_render.elapsed() >= Duration::from_secs(1) {
            last_render = Instant::now();
            render(&mut display, &st, backlight.as_ref());
        }

        std::thread::sleep(Duration::from_millis(20));
    }
}

fn log_status(st: &State, backlight: Option<&Bl>, tag: &str) {
    log::info!(
        "accept {tag}: uptime_s={} boot_count={} reset={} mode={} bl={}% int_edges={} sim_taps={} adc_raw={} i2c={}",
        st.uptime_s(),
        st.boot_count,
        st.reset_name,
        st.mode,
        backlight.map(|b| b.percent()).unwrap_or(0),
        int_edges(),
        st.sim_taps,
        st.adc_last
            .map(|v| v.to_string())
            .unwrap_or_else(|| "-".into()),
        st.i2c_scan
            .as_ref()
            .map(|s| s.summary())
            .unwrap_or_else(|| "-".into())
    );
}

fn log_adc(st: &State) {
    #[cfg(feature = "qemu")]
    log::info!(
        "accept adc: stub (QEMU has no ADC model) uptime_s={}",
        st.uptime_s()
    );
    #[cfg(not(feature = "qemu"))]
    match st.adc_last {
        Some(raw) => {
            // 未校准粗估：12bit/12dB 满量程按 3.3V 线性折算
            // GPIO5 脚电压，BAT 节点再乘分压比 133/100。
            // 假满电时 BAT≈4.2V → 脚上≈3.16V，接近满量程、
            // 可能饱和（raw 贴 4095）；饱和本身就是验收数据，
            // 精确电压以万用表量 VIN/VOUT-BAT 为准。
            let pin_mv = raw * 3300 / 4095;
            let bat_mv = pin_mv * 133 / 100;
            log::info!(
                "accept adc: gpio{} raw={raw}/4095 pin~{pin_mv}mV bat_node~{bat_mv}mV (uncalibrated, fake-full expected) uptime_s={}",
                board::BATTERY_ADC_FAKE,
                st.uptime_s()
            );
        }
        None => log::warn!("accept adc: no reading (init/read failed)"),
    }
}

fn set_backlight(backlight: &mut Option<Bl>, percent: u8) {
    if let Some(bl) = backlight.as_mut() {
        if let Err(e) = bl.set_percent(percent) {
            log::error!("accept: backlight set {percent}% failed: {e:?}");
        }
    } else {
        log::warn!("accept: backlight unavailable, cannot set {percent}%");
    }
}

fn print_help() {
    log::info!("accept commands (one per line, UART0 115200):");
    log::info!("  help                 this menu");
    log::info!("  status               print one status line now");
    log::info!("  mark <text>          marker line in log (align with meter readings)");
    log::info!("  hb <secs>            heartbeat interval (default 10)");
    log::info!("  adc on|off|<secs>    GPIO5 ADC raw print (default every 2s)");
    log::info!("  int                  INT edge count + level;  int reset = clear");
    log::info!("  i2cscan              rescan I2C bus (identity: 0x55 touch + 0x18 ES8311)");
    log::info!("  bl <0-100>           backlight percent;  bl cycle / bl stop");
    log::info!("  state read|off       reading state (bl 5%, screen on) / screen+bl off");
    log::info!(
        "  light [secs] [int]   light sleep, timer wake (default 30s), +int = touch wake too"
    );
    log::info!(
        "  deep [secs] [int]    deep sleep, timer wake (default 60s), +int = EXT1 GPIO3 wake too"
    );
    log::info!("  n|p|m|t <x> <y>      simulated tap (QEMU: counts as simulated INT edge)");
    log::info!("  reboot               esp_restart (next boot reset=SW)");
}

#[allow(clippy::too_many_arguments)]
fn handle_command(
    line: &str,
    st: &mut State,
    display: &mut Option<crate::display::Display>,
    backlight: &mut Option<Bl>,
    _adc: &Option<Adc>,
    touch: &mut TouchSlot,
) {
    if line.is_empty() {
        return;
    }
    st.last_cmd = line.to_string();
    let mut parts = line.split_whitespace();
    let cmd = parts.next().unwrap_or("");
    match cmd {
        "help" => print_help(),
        "status" => log_status(st, backlight.as_ref(), "status"),
        "mark" => {
            let text = line.strip_prefix("mark").unwrap_or("").trim();
            log::info!(
                "accept MARK uptime_s={} mode={} bl={}% : {text}",
                st.uptime_s(),
                st.mode,
                backlight.as_ref().map(|b| b.percent()).unwrap_or(0)
            );
        }
        "hb" => match parts.next().and_then(|v| v.parse::<u64>().ok()) {
            Some(secs) if (1..=3600).contains(&secs) => {
                st.hb_every = Duration::from_secs(secs);
                log::info!("accept hb: every {secs}s");
            }
            _ => log::warn!("accept hb: usage: hb <1-3600>"),
        },
        "adc" => match parts.next() {
            Some("off") => {
                st.adc_every = None;
                log::info!("accept adc: periodic print off");
            }
            Some("on") | None => {
                st.adc_every = Some(Duration::from_secs(2));
                log_adc(st);
            }
            Some(v) => match v.parse::<u64>() {
                Ok(secs) if (1..=3600).contains(&secs) => {
                    st.adc_every = Some(Duration::from_secs(secs));
                    log::info!("accept adc: every {secs}s");
                }
                _ => log::warn!("accept adc: usage: adc on|off|<1-3600>"),
            },
        },
        "int" => {
            if parts.next() == Some("reset") {
                INT_EDGES.store(0, core::sync::atomic::Ordering::Relaxed);
                log::info!("accept int: counter cleared");
            } else {
                log::info!(
                    "accept int: edges={} level={} sim_taps={} uptime_s={}",
                    int_edges(),
                    int_level_name(),
                    st.sim_taps,
                    st.uptime_s()
                );
            }
        }
        "i2cscan" | "scan" => {
            #[cfg(feature = "qemu")]
            {
                let _ = touch;
                log::info!("accept i2cscan: QEMU stub, no I2C bus model - NOT identity evidence");
            }
            #[cfg(not(feature = "qemu"))]
            {
                // 先放掉触摸驱动的总线再扫，扫完恢复；
                // 两条总线同引脚并存会互相打架（见模块头）。
                *touch = None;
                st.i2c_scan = Some(i2c_scan());
                *touch = match crate::touch::Touch::new_i2c_only() {
                    Ok(t) => Some(t),
                    Err(e) => {
                        log::error!("accept: touch re-init after i2cscan failed: {e:?}");
                        None
                    }
                };
            }
        }
        "bl" => match parts.next() {
            Some("cycle") => {
                st.mode = "bl-cycle";
                st.bl_cycle = Some((0, Instant::now()));
                set_backlight(backlight, BL_CYCLE[0]);
                log::info!(
                    "accept bl cycle: start {}% steps {:?} every {}s - record current per step",
                    BL_CYCLE[0],
                    BL_CYCLE,
                    BL_CYCLE_STEP.as_secs()
                );
            }
            Some("stop") => {
                st.bl_cycle = None;
                log::info!(
                    "accept bl cycle: stopped at {}%",
                    backlight.as_ref().map(|b| b.percent()).unwrap_or(0)
                );
            }
            Some(v) => match v.parse::<u8>() {
                Ok(pct) if pct <= 100 => {
                    st.mode = "bl";
                    st.bl_cycle = None;
                    set_backlight(backlight, pct);
                    log::info!("accept bl: {pct}% - record current now");
                }
                _ => log::warn!("accept bl: usage: bl <0-100>|cycle|stop"),
            },
            None => log::warn!("accept bl: usage: bl <0-100>|cycle|stop"),
        },
        "state" => match parts.next() {
            Some("read") => {
                st.mode = "read";
                st.bl_cycle = None;
                if let Some(d) = display.as_mut() {
                    if let Err(e) = d.set_display_on(true) {
                        log::warn!("accept: display on failed: {e:?}");
                    }
                }
                set_backlight(backlight, crate::backlight::DEFAULT_PERCENT);
                log::info!(
                    "accept state: read (screen on, bl {}%) - record current now",
                    crate::backlight::DEFAULT_PERCENT
                );
            }
            Some("off") => {
                st.mode = "off";
                st.bl_cycle = None;
                set_backlight(backlight, 0);
                if let Some(d) = display.as_mut() {
                    if let Err(e) = d.set_display_on(false) {
                        log::warn!("accept: display off failed: {e:?}");
                    }
                }
                log::info!("accept state: off (screen off, bl 0%, CPU awake) - record current now");
            }
            _ => log::warn!("accept state: usage: state read|off"),
        },
        "light" | "deep" => {
            let mut secs: u64 = if cmd == "light" { 30 } else { 60 };
            let mut wake_int = false;
            for arg in parts {
                if arg == "int" {
                    wake_int = true;
                } else if let Ok(v) = arg.parse::<u64>() {
                    secs = v.clamp(1, 86_400);
                } else {
                    log::warn!("accept {cmd}: unknown arg {arg:?} (usage: {cmd} [secs] [int])");
                    return;
                }
            }
            sleep_command(cmd, secs, wake_int, st, display, backlight);
        }
        "n" | "p" | "m" | "t" => {
            let (x, y) = match cmd {
                "n" => (280, 240),
                "p" => (40, 240),
                "m" => (160, 240),
                _ => {
                    let x = parts.next().and_then(|v| v.parse::<u16>().ok());
                    let y = parts.next().and_then(|v| v.parse::<u16>().ok());
                    match (x, y) {
                        (Some(x), Some(y)) => {
                            (x.min(board::LCD_WIDTH - 1), y.min(board::LCD_HEIGHT - 1))
                        }
                        _ => {
                            log::warn!("accept tap: usage: t <x> <y>");
                            return;
                        }
                    }
                }
            };
            st.sim_taps += 1;
            st.last_tap = Some((x, y));
            #[cfg(feature = "qemu")]
            {
                // QEMU 无 INT 模型：注入点按合成一个下降沿，
                // 验证计数/日志/屏幕逻辑；日志标 simulated，
                // 不冒充真 INT（真机分支不走这里）。
                INT_EDGES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
                log::info!(
                    "accept tap simulated: x={x} y={y} sim_taps={} int_edges={} (simulated)",
                    st.sim_taps,
                    int_edges()
                );
            }
            #[cfg(not(feature = "qemu"))]
            log::info!(
                "accept tap simulated: x={x} y={y} sim_taps={} int_edges={} (real INT unchanged)",
                st.sim_taps,
                int_edges()
            );
        }
        "reboot" => {
            nvs_persist_uptime(st.uptime_s());
            log::info!(
                "accept reboot: esp_restart now (uptime_s={})",
                st.uptime_s()
            );
            unsafe { sys::esp_restart() }
        }
        other => log::warn!("accept: unknown command {other:?} (try help)"),
    }
}

/// light/deep sleep 状态切换（电流表人工读数）。
/// 真机真睡；QEMU 只模拟延时（上限 3s）并明示 stub。
fn sleep_command(
    kind: &str,
    secs: u64,
    wake_int: bool,
    st: &mut State,
    display: &mut Option<crate::display::Display>,
    backlight: &mut Option<Bl>,
) {
    st.bl_cycle = None;
    nvs_persist_uptime(st.uptime_s());
    #[cfg(feature = "qemu")]
    {
        let _ = (display, backlight);
        st.mode = if kind == "light" {
            "light(stub)"
        } else {
            "deep(stub)"
        };
        log::info!(
            "accept {kind}: QEMU stub, simulating {secs}s sleep (wake_int={wake_int}) with 3s delay - NOT real sleep, current reading invalid"
        );
        std::thread::sleep(Duration::from_secs(secs.min(3)));
        st.mode = "read";
        log::info!(
            "accept {kind}: stub wake (simulated) uptime_s={} int_edges={}",
            st.uptime_s(),
            int_edges()
        );
    }
    #[cfg(not(feature = "qemu"))]
    {
        if kind == "light" {
            st.mode = "light";
            log::info!(
                "accept light: entering light sleep {secs}s wake_int={wake_int} bl={}% - record current now (heartbeat pauses)",
                backlight.as_ref().map(|b| b.percent()).unwrap_or(0)
            );
            let before = Instant::now();
            match power::enter_light_sleep_timed(secs, wake_int) {
                Ok(cause) => {
                    log::info!(
                        "accept light: woke cause={cause:?} slept_s={} uptime_s={} int_edges={}",
                        before.elapsed().as_secs(),
                        st.uptime_s(),
                        int_edges()
                    );
                }
                Err(e) => log::error!("accept light: failed: {e:?} (still awake)"),
            }
            st.mode = "read";
        } else {
            st.mode = "deep";
            // 深睡前关背光+熄屏（与阅读器深睡口径一致，
            // power 模块头）：电流读数才是深睡档。
            set_backlight(backlight, 0);
            if let Some(d) = display.as_mut() {
                if let Err(e) = d.set_display_on(false) {
                    log::warn!("accept: display off before deep sleep failed: {e:?}");
                }
            }
            log::info!(
                "accept deep: entering deep sleep {secs}s wake_int={wake_int} (timer fallback always on) - record current now; wake = reboot, check reset=DEEPSLEEP wake_cause"
            );
            match power::enter_deep_sleep_timed(secs, wake_int) {
                Ok(never) => match never {},
                Err(e) => {
                    log::error!("accept deep: refused/failed: {e:?} (still awake)");
                    st.mode = "read";
                    if let Some(d) = display.as_mut() {
                        let _ = d.set_display_on(true);
                    }
                    set_backlight(backlight, crate::backlight::DEFAULT_PERCENT);
                }
            }
        }
    }
}

/// 验收状态页：大字开机时长 + 计数/档位，拍照与电流表
/// 读数同框记录用。黑屏（init 表未填）时不影响串口验收。
fn render(display: &mut Option<crate::display::Display>, st: &State, backlight: Option<&Bl>) {
    let Some(d) = display.as_mut() else { return };
    let theme = d.theme;
    d.framebuffer.fill(theme.bg565());
    let mut y = 36;
    let mut line = |d: &mut crate::display::Display, text: &str, px: u8, color: u16, dy: i32| {
        d.fonts
            .draw_text(&mut d.framebuffer, text, 16, y, px, color);
        y += dy;
    };
    line(d, "验收模式 ACCEPTANCE", 20, theme.ink565(), 34);
    if cfg!(feature = "qemu") {
        line(d, "QEMU stub 数值全假", 16, theme.accent565(), 28);
    }
    line(
        d,
        &format!("开机 {}s  boot#{}", st.uptime_s(), st.boot_count),
        20,
        theme.ink565(),
        34,
    );
    line(
        d,
        &format!("复位 {} 唤醒 {}", st.reset_name, st.wake_name),
        16,
        theme.muted565(),
        28,
    );
    line(
        d,
        &format!("INT边沿 {} 电平{}", int_edges(), int_level_name()),
        16,
        theme.ink565(),
        28,
    );
    line(
        d,
        &format!(
            "ADC raw {}",
            st.adc_last
                .map(|v| v.to_string())
                .unwrap_or_else(|| "-".into())
        ),
        16,
        theme.ink565(),
        28,
    );
    line(
        d,
        &format!(
            "状态 {} 背光 {}%",
            st.mode,
            backlight.map(|b| b.percent()).unwrap_or(0)
        ),
        16,
        theme.ink565(),
        28,
    );
    if let Some((x, y_tap)) = st.last_tap {
        line(
            d,
            &format!("触摸 {x},{y_tap} 模拟{}", st.sim_taps),
            16,
            theme.muted565(),
            28,
        );
    }
    if let Some(scan) = &st.i2c_scan {
        line(
            d,
            &format!("I2C {}", scan.summary()),
            16,
            theme.accent565(),
            28,
        );
    }
    line(d, "串口 help 看菜单", 16, theme.muted565(), 28);
    if !st.last_cmd.is_empty() {
        line(d, &format!("> {}", st.last_cmd), 16, theme.muted565(), 28);
    }
    if let Err(e) = d.flush_full_frame() {
        log::warn!("accept: flush failed: {e:?}");
    }
}

/// 判定结论（纯逻辑，口径 docs/acceptance.md 第 0 项）。
fn scan_verdict(found: &[u8]) -> &'static str {
    let has = |a: u8| found.contains(&a);
    if has(0x3B) {
        "FAIL-Guition-0x3B"
    } else if has(0x55) && has(0x18) {
        "PASS-ES3C35P-like"
    } else if has(0x55) {
        "touch-ok-ES8311-missing"
    } else if has(0x18) {
        "ES8311-ok-touch-missing"
    } else {
        "FAIL-none-found"
    }
}

/// I2C 扫描定身份。调用方保证此刻触摸驱动未持有总线
/// （开机在触摸初始化之前、菜单重扫先放掉触摸）。
/// RST 脉冲后建 I2C0 总线逐地址 probe，扫完删总线
/// 把引脚/端口还回去。probe 速率 IDF 内部固定
/// 100kHz（i2c_master_probe 实现），NACK 返回
/// ESP_ERR_NOT_FOUND 是正常「无此器件」，不打错误日志。
#[cfg(not(feature = "qemu"))]
fn i2c_scan() -> ScanResult {
    log::info!(
        "I2CSCAN start: board={} SDA=GPIO{} SCL=GPIO{} RST=GPIO{} (expect SDA38/SCL39/RST48 with board-jc4832)",
        board::BOARD_NAME,
        board::TOUCH_SDA,
        board::TOUCH_SCL,
        board::TOUCH_RST
    );
    unsafe {
        // 触摸 RST 脉冲：不脉冲时 ST77922 触摸可能不
        // 应答（悬空时好时坏，touch 模块头）。旧板无
        // 独立 RST 脚（-1）跳过。
        if board::TOUCH_RST >= 0 {
            let _ = sys::gpio_set_direction(board::TOUCH_RST, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
            let _ = sys::gpio_set_level(board::TOUCH_RST, 0);
            std::thread::sleep(Duration::from_millis(20));
            let _ = sys::gpio_set_level(board::TOUCH_RST, 1);
            std::thread::sleep(Duration::from_millis(300));
            log::info!("I2CSCAN touch RST pulse done (low 20ms, wait 300ms)");
        }

        let mut bus_config: sys::i2c_master_bus_config_t = core::mem::zeroed();
        bus_config.i2c_port = 0; // I2C0，显式钉端口不靠自动选
        bus_config.sda_io_num = board::TOUCH_SDA;
        bus_config.scl_io_num = board::TOUCH_SCL;
        bus_config.__bindgen_anon_1.clk_source = sys::soc_periph_i2c_clk_src_t_I2C_CLK_SRC_DEFAULT;
        bus_config.glitch_ignore_cnt = 7;
        bus_config.flags.set_enable_internal_pullup(1);

        let mut bus: sys::i2c_master_bus_handle_t = core::ptr::null_mut();
        if let Err(e) = check(sys::i2c_new_master_bus(&bus_config, &mut bus)) {
            log::error!("I2CSCAN FAIL: bus init failed: {e:?} (touch driver still holding bus?)");
            return ScanResult {
                found: Vec::new(),
                verdict: "FAIL-bus-init",
            };
        }

        let mut found = Vec::new();
        let mut timeouts = 0u32;
        for addr in 0x08u16..=0x77 {
            // 50ms/地址：NACK 立即返回，总线卡死时
            // 112 个地址最坏约 6s，不会无限挂。
            match sys::i2c_master_probe(bus, addr, 50) {
                sys::ESP_OK => {
                    let tag = match addr {
                        0x55 => " <- ST77922 touch (expected)",
                        0x18 => " <- ES8311 codec (expected)",
                        0x3B => " <- AXS15231B touch (Guition board!)",
                        _ => "",
                    };
                    log::info!("I2CSCAN found {addr:#04x}{tag}");
                    found.push(addr as u8);
                }
                sys::ESP_ERR_NOT_FOUND => {}
                err => {
                    timeouts += 1;
                    log::warn!("I2CSCAN probe {addr:#04x} error {err} (timeout/bus stuck?)");
                }
            }
        }
        let _ = sys::i2c_del_master_bus(bus);

        let verdict = scan_verdict(&found);
        let result = ScanResult { found, verdict };
        log::info!("I2CSCAN done: {} timeouts={timeouts}", result.summary());
        match verdict {
            "PASS-ES3C35P-like" => log::info!(
                "I2CSCAN VERDICT PASS: 0x55+0x18 present, ES3C35P-like board identity confirmed"
            ),
            "FAIL-Guition-0x3B" => log::error!(
                "I2CSCAN VERDICT FAIL: 0x3B present, Guition AXS15231B board - pin table and direct-battery plan VOID, stop and re-verify"
            ),
            "FAIL-none-found" => log::error!(
                "I2CSCAN VERDICT FAIL: nothing answered - check board-jc4832 feature built, USB power, pull-ups"
            ),
            _ => log::warn!(
                "I2CSCAN VERDICT PARTIAL: {verdict} - one expected device missing, check RST timing / codec power"
            ),
        }
        result
    }
}

fn int_level_name() -> &'static str {
    #[cfg(feature = "qemu")]
    {
        "stub"
    }
    #[cfg(not(feature = "qemu"))]
    {
        if unsafe { sys::gpio_get_level(board::TOUCH_INT) } == 1 {
            "high"
        } else {
            "low"
        }
    }
}

fn reset_reason_name(reason: sys::esp_reset_reason_t) -> &'static str {
    match reason {
        sys::esp_reset_reason_t_ESP_RST_POWERON => "POWERON",
        sys::esp_reset_reason_t_ESP_RST_EXT => "EXT",
        sys::esp_reset_reason_t_ESP_RST_SW => "SW",
        sys::esp_reset_reason_t_ESP_RST_PANIC => "PANIC",
        sys::esp_reset_reason_t_ESP_RST_INT_WDT => "INT_WDT",
        sys::esp_reset_reason_t_ESP_RST_TASK_WDT => "TASK_WDT",
        sys::esp_reset_reason_t_ESP_RST_WDT => "WDT",
        sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "DEEPSLEEP",
        sys::esp_reset_reason_t_ESP_RST_BROWNOUT => "BROWNOUT",
        sys::esp_reset_reason_t_ESP_RST_SDIO => "SDIO",
        sys::esp_reset_reason_t_ESP_RST_USB => "USB",
        sys::esp_reset_reason_t_ESP_RST_JTAG => "JTAG",
        sys::esp_reset_reason_t_ESP_RST_EFUSE => "EFUSE",
        sys::esp_reset_reason_t_ESP_RST_PWR_GLITCH => "PWR_GLITCH",
        sys::esp_reset_reason_t_ESP_RST_CPU_LOCKUP => "CPU_LOCKUP",
        _ => "UNKNOWN",
    }
}

fn wake_cause_name() -> &'static str {
    let cause = unsafe { sys::esp_sleep_get_wakeup_cause() };
    match cause {
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_TIMER => "TIMER",
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_GPIO => "GPIO",
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_EXT1 => {
            let status = unsafe { sys::esp_sleep_get_ext1_wakeup_status() };
            if status & (1u64 << board::TOUCH_INT) != 0 {
                "EXT1_INT_GPIO3"
            } else {
                "EXT1_OTHER"
            }
        }
        sys::esp_sleep_source_t_ESP_SLEEP_WAKEUP_UNDEFINED => "UNDEFINED",
        _ => "OTHER",
    }
}

// --- NVS 开机账（accept 命名空间，与 reader 书签/设置隔离）---

const NVS_NS: &core::ffi::CStr = c"accept";
const NVS_BOOT_COUNT: &core::ffi::CStr = c"boot_cnt";
const NVS_LAST_RESET: &core::ffi::CStr = c"last_rst";
const NVS_LAST_UPTIME: &core::ffi::CStr = c"last_up";

/// 读上次开机账并写入本次：返回 (本次 boot_count, 上次
/// 运行时长秒, 上次复位原因原始值)。失败返回 (0,0,0) 并
/// 打日志——开机账坏了不许挡验收。
fn nvs_boot_record(reset_raw: u32) -> (u32, u32, u32) {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        if let Err(e) = check(sys::nvs_open(
            NVS_NS.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        )) {
            log::error!("accept nvs open failed: {e:?}");
            return (0, 0, 0);
        }
        let get = |key: &core::ffi::CStr| -> u32 {
            let mut v: u32 = 0;
            if sys::nvs_get_u32(handle, key.as_ptr(), &mut v) == sys::ESP_OK {
                v
            } else {
                0
            }
        };
        let boot_count = get(NVS_BOOT_COUNT).wrapping_add(1);
        let prev_uptime = get(NVS_LAST_UPTIME);
        let prev_reset = get(NVS_LAST_RESET);
        let _ = sys::nvs_set_u32(handle, NVS_BOOT_COUNT.as_ptr(), boot_count);
        let _ = sys::nvs_set_u32(handle, NVS_LAST_RESET.as_ptr(), reset_raw);
        let _ = sys::nvs_set_u32(handle, NVS_LAST_UPTIME.as_ptr(), 0);
        if let Err(e) = check(sys::nvs_commit(handle)) {
            log::error!("accept nvs commit failed: {e:?}");
        }
        sys::nvs_close(handle);
        (boot_count, prev_uptime, prev_reset)
    }
}

fn nvs_persist_uptime(uptime_s: u64) {
    unsafe {
        let mut handle: sys::nvs_handle_t = 0;
        if check(sys::nvs_open(
            NVS_NS.as_ptr(),
            sys::nvs_open_mode_t_NVS_READWRITE,
            &mut handle,
        ))
        .is_err()
        {
            return;
        }
        let _ = sys::nvs_set_u32(
            handle,
            NVS_LAST_UPTIME.as_ptr(),
            uptime_s.min(u64::from(u32::MAX)) as u32,
        );
        let _ = sys::nvs_commit(handle);
        sys::nvs_close(handle);
    }
}

// --- 串口输入（UART0 驱动 + VFS stdin，后台线程逐行）---
//
// 与 qemu.rs 同一做法：ESP-IDF 默认 stdin 不接 UART 驱动，
// read 永远等不到输入。装 UART0 驱动并把 VFS stdin 切到
// 驱动路径，日志输出不受影响。验收模式独占 stdin，
// qemu 的 QemuTouch 在 acceptance 构建下不构造、不抢输入。

fn spawn_serial_reader() -> Receiver<String> {
    unsafe {
        let mut config: sys::uart_config_t = core::mem::zeroed();
        config.baud_rate = 115_200;
        config.data_bits = sys::uart_word_length_t_UART_DATA_8_BITS;
        config.parity = sys::uart_parity_t_UART_PARITY_DISABLE;
        config.stop_bits = sys::uart_stop_bits_t_UART_STOP_BITS_1;
        config.flow_ctrl = sys::uart_hw_flowcontrol_t_UART_HW_FLOWCTRL_DISABLE;
        let _ = sys::uart_param_config(sys::uart_port_t_UART_NUM_0, &config);
        let _ = sys::uart_driver_install(
            sys::uart_port_t_UART_NUM_0,
            1024,
            0,
            0,
            core::ptr::null_mut(),
            0,
        );
        sys::esp_vfs_dev_uart_use_driver(sys::uart_port_t_UART_NUM_0 as i32);
    }
    let (tx, rx) = channel::<String>();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin();
        let mut line = String::new();
        let mut byte = [0u8; 1];
        loop {
            match stdin.read(&mut byte) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    let ch = byte[0] as char;
                    if ch == '\n' || ch == '\r' {
                        if !line.trim().is_empty() {
                            let _ = tx.send(line.trim().to_string());
                        }
                        line.clear();
                    } else if line.len() < 128 {
                        line.push(ch);
                    }
                }
            }
        }
    });
    rx
}

// --- 真机专用：INT 计数安装 + GPIO5 ADC ---

/// GPIO3 输入 + 内部上拉 + 下降沿中断计数（配置与 touch
/// 模块一致，见 touch.rs 模块头；验收模式单独持有引脚，
/// I2C 触摸走 Touch::new_i2c_only 不抢 INT）。
#[cfg(not(feature = "qemu"))]
fn install_int_counter(
    pin: AnyInputPin<'_>,
) -> Result<PinDriver<'_, esp_idf_svc::hal::gpio::Input>> {
    let mut pin = PinDriver::input(pin, Pull::Up)?;
    pin.set_interrupt_type(InterruptType::NegEdge)?;
    // SAFETY: 回调只做原子计数，无捕获、无阻塞，ISR 安全。
    unsafe {
        pin.subscribe(|| {
            INT_EDGES.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        })?;
    }
    pin.enable_interrupt()?;
    Ok(pin)
}

/// QEMU 无 ADC 模型：替身类型，只为让命令处理签名两边同形。
#[cfg(feature = "qemu")]
struct Adc;

/// GPIO5 ADC1 CH4 oneshot 原始读数。只为验收看假满电原始
/// 值（见模块头例外说明），不校准、不换算电量。
#[cfg(not(feature = "qemu"))]
struct Adc {
    handle: sys::adc_oneshot_unit_handle_t,
}

#[cfg(not(feature = "qemu"))]
impl Adc {
    fn new() -> Result<Self> {
        unsafe {
            let mut unit_cfg: sys::adc_oneshot_unit_init_cfg_t = core::mem::zeroed();
            unit_cfg.unit_id = sys::adc_unit_t_ADC_UNIT_1;
            unit_cfg.ulp_mode = sys::adc_ulp_mode_t_ADC_ULP_MODE_DISABLE;
            let mut handle: sys::adc_oneshot_unit_handle_t = core::ptr::null_mut();
            check(sys::adc_oneshot_new_unit(&unit_cfg, &mut handle))?;
            let mut chan_cfg: sys::adc_oneshot_chan_cfg_t = core::mem::zeroed();
            // 12dB 衰减量程最大：脚上假满电约 3.16V 已接近
            // 满量程，衰减再小必然饱和、看不出漂移。
            chan_cfg.atten = sys::adc_atten_t_ADC_ATTEN_DB_12;
            chan_cfg.bitwidth = sys::adc_bitwidth_t_ADC_BITWIDTH_12;
            check(sys::adc_oneshot_config_channel(
                handle,
                // ESP32-S3 GPIO5 = ADC1_CH4（datasheet 引脚表）。
                sys::adc_channel_t_ADC_CHANNEL_4,
                &chan_cfg,
            ))?;
            Ok(Self { handle })
        }
    }

    fn read_raw(&self) -> Result<i32> {
        let mut raw: core::ffi::c_int = 0;
        unsafe {
            check(sys::adc_oneshot_read(
                self.handle,
                sys::adc_channel_t_ADC_CHANNEL_4,
                &mut raw,
            ))?;
        }
        Ok(raw)
    }
}
