//! 触摸：驱动 IC 内置 TP，I2C 轮询 + INT 下降沿计数。
//! 默认旧板 AXS15231B（0x3B/GPIO3，方案书 §4/§5.3）；
//! feature `board-jc4832` 新板 ST77922 内置触摸
//! （0x55/GPIO47，docs/st77922-port.md §4）：乐鑫无
//! ST77922 触摸组件，本模块自写 I2C master 驱动——
//! RST GPIO48 脉冲（低 20ms→高→等 250ms）、16 位大端
//! 寄存器地址 repeated-start 读、0x0014 报告块整块读、
//! 坐标 320×480 与显示 1:1 只 clamp 不交换/镜像。
//! INT 分工两板同：只作边沿信号，「有触摸」以 I2C 为准。
//!
//! - 坐标走官方组件的 esp_lcd_touch 接口轮询读取
//!   （esp_lcd_touch_read_data + get_data），寄存器协议不自己猜；
//! - INT 归本模块自己管（下降沿中断计数），**不交给 esp_lcd_touch
//!   驱动**（int_gpio_num = -1）：驱动的 ISR 与睡眠 EXT1/GPIO wakeup
//!   配置会互相打架，唤醒路径必须由 power 模块独占配置；
//! - INT 行为：空闲高、触摸时重复负脉冲（约 20~30 次/按压），
//!   内部上拉、下降沿计数。不要用低电平判定「正在触摸」——
//!   脉冲间隙电平是高的；「有触摸」以 I2C 读到的点为准，
//!   INT 只作「该去读一次了 / 该唤醒了」的边沿信号；
//! - INT 是否真接通（R17 贴装）、Sleep In 后是否还发脉冲、
//!   能否唤醒睡眠，全部待实测（方案书 §7 验收第 3 项），
//!   状态机因此分 A/B 两支，见 power 模块。轮询路径在两支下都成立。
//!
//! I2C 用 IDF 新版 master 驱动（i2c_new_master_bus），与
//! esp_lcd_new_panel_io_i2c 的 bus handle 配套；不要混用旧版
//! i2c_driver_install（legacy 驱动的 port 号不是 bus handle）。
//!
//! io_config 手填值已对表组件头文件
//! ESP_LCD_TOUCH_IO_I2C_AXS15231B_CONFIG_EX(400000) 宏展开：
//! dev_addr=0x3B、control_phase_bytes=1、dc_bit_offset=0、
//! lcd_cmd_bits=8、disable_control_phase=1、scl_speed_hz=400000；
//! 宏未设 lcd_param_bits（保持 0），i2c 配置也没有
//! trans_queue_depth 字段（那是 SPI panel IO 的字段）。

use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use esp_idf_svc::hal::gpio::{InterruptType, PinDriver, Pull};
use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

/// I2C 时钟：组件示例用 400kHz（CONFIG_EX(400000)）。
const I2C_FREQ_HZ: u32 = 400_000;

/// INT 下降沿累计计数（ISR 里只做原子加一，不碰 I2C/日志）。
static INT_EDGE_COUNT: AtomicU32 = AtomicU32::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchPoint {
    pub x: u16,
    pub y: u16,
    pub strength: u16,
    /// 接触面积（ST77922 area；旧板无此字段填 1，
    /// 免幽灵判定把旧板全判可疑）。
    pub area: u8,
    /// 本次报告有效点数（幽灵判定：多点可疑）。
    pub points: u8,
}

pub struct Touch<'d> {
    bus: sys::i2c_master_bus_handle_t,
    #[cfg(not(feature = "board-jc4832"))]
    io: sys::esp_lcd_panel_io_handle_t,
    #[cfg(not(feature = "board-jc4832"))]
    tp: sys::esp_lcd_touch_handle_t,
    /// ST77922 触摸 I2C 设备句柄（0x55）与报告点数上限。
    #[cfg(feature = "board-jc4832")]
    dev: sys::i2c_master_dev_handle_t,
    #[cfg(feature = "board-jc4832")]
    max_touches: u8,
    /// INT 引脚驱动，持有它中断才有效。引脚类型由调用方传入
    /// （peripherals.pins.gpio3），用 AnyInputPin 擦除具体类型。
    /// esp-idf-hal 0.48 的 PinDriver 只有生命周期 + MODE 两个
    /// 泛型参数，具体引脚类型在构造时就被擦除了。
    /// new_i2c_only 时为 None（INT 归调用方自己管，见下）。
    _int_pin: Option<PinDriver<'d, esp_idf_svc::hal::gpio::Input>>,
    last_seen_edges: u32,
}

impl<'d> Touch<'d> {
    pub fn new(int_pin: esp_idf_svc::hal::gpio::AnyInputPin<'d>) -> Result<Self> {
        Self::new_inner(Some(int_pin))
    }

    /// 只初始化 I2C 触摸驱动、不碰 INT 引脚。验收模式专用
    /// （acceptance 模块自己持有 GPIO3 做边沿计数，I2C 初始化
    /// 失败不挡 INT 验收）；阅读器 main 不要用这个入口——
    /// INT 计数/唤醒路径靠 Touch::new 一并装好。此时
    /// int_edge_count/int_edge_pending 恒为 0/false，不要读。
    #[cfg(all(feature = "acceptance", not(feature = "qemu")))]
    pub fn new_i2c_only() -> Result<Self> {
        Self::new_inner(None)
    }

    fn new_inner(int_pin: Option<esp_idf_svc::hal::gpio::AnyInputPin<'d>>) -> Result<Self> {
        // --- INT：输入 + 内部上拉 + 下降沿中断计数 ---
        // esp-idf-hal 0.48：上拉在 PinDriver::input 构造时传入，
        // set_pull 已是私有方法。
        let pin = match int_pin {
            Some(int_pin) => {
                let mut pin = PinDriver::input(int_pin, Pull::Up)?;
                pin.set_interrupt_type(InterruptType::NegEdge)?;
                // SAFETY: 回调只做原子计数，无捕获、无阻塞，ISR 安全。
                unsafe {
                    pin.subscribe(|| {
                        INT_EDGE_COUNT.fetch_add(1, Ordering::Relaxed);
                    })?;
                }
                pin.enable_interrupt()?;
                Some(pin)
            }
            None => None,
        };

        unsafe {
            // --- I2C master bus（SDA=4 / SCL=8，注意原理图网名标反，
            //     以 board 常量为准）---
            let mut bus_config: sys::i2c_master_bus_config_t = core::mem::zeroed();
            bus_config.i2c_port = -1; // 自动选空闲 port
            bus_config.sda_io_num = board::TOUCH_SDA;
            bus_config.scl_io_num = board::TOUCH_SCL;
            // clk_source 在 C 里是匿名 union 成员（__bindgen_anon_1）；
            // i2c_clock_source_t 是 soc_periph_i2c_clk_src_t 的别名，
            // 枚举值带原类型名前缀。
            bus_config.__bindgen_anon_1.clk_source =
                sys::soc_periph_i2c_clk_src_t_I2C_CLK_SRC_DEFAULT;
            bus_config.glitch_ignore_cnt = 7;
            bus_config.flags.set_enable_internal_pullup(1);

            let mut bus: sys::i2c_master_bus_handle_t = ptr::null_mut();
            check(sys::i2c_new_master_bus(&bus_config, &mut bus))?;

            #[cfg(not(feature = "board-jc4832"))]
            let (io, tp) = {
                // --- Panel IO（等价 ESP_LCD_TOUCH_IO_I2C_AXS15231B_CONFIG_EX
                //     展开，已对表组件头，见模块头）---
                // lcd_param_bits 宏未设、保持 zeroed 的 0，不要顺手填 8。
                let mut io_config: sys::esp_lcd_panel_io_i2c_config_t = core::mem::zeroed();
                io_config.dev_addr = board::TOUCH_I2C_ADDR as u32;
                io_config.control_phase_bytes = 1;
                io_config.dc_bit_offset = 0;
                io_config.lcd_cmd_bits = 8;
                io_config.scl_speed_hz = I2C_FREQ_HZ;
                io_config.flags.set_disable_control_phase(1);

                let mut io: sys::esp_lcd_panel_io_handle_t = ptr::null_mut();
                // esp_lcd_new_panel_io_i2c 在 C 里是 _Generic 宏（按 bus
                // 类型分发 v1/v2），bindgen 生成不了；新版 I2C master
                // bus handle 对应 _v2，legacy port 号才用 _v1。
                check(sys::esp_lcd_new_panel_io_i2c_v2(bus, &io_config, &mut io))?;

                // --- Touch 驱动：INT/RST 都不交给驱动（见模块头）---
                let mut tp_config: sys::esp_lcd_touch_config_t = core::mem::zeroed();
                tp_config.x_max = board::LCD_WIDTH;
                tp_config.y_max = board::LCD_HEIGHT;
                tp_config.rst_gpio_num = -1; // RST 与 EN 同网
                tp_config.int_gpio_num = -1; // INT 由本模块/power 独占
                                             // levels/flags 全 0：reset 低有效、interrupt 低有效、
                                             // 不 swap/mirror。180° 软件旋转时同步改 mirror 并变换坐标。
                let mut tp: sys::esp_lcd_touch_handle_t = ptr::null_mut();
                check(sys::esp_lcd_touch_new_i2c_axs15231b(
                    io, &tp_config, &mut tp,
                ))?;
                (io, tp)
            };

            #[cfg(feature = "board-jc4832")]
            let (dev, max_touches) = {
                // --- ST77922 内置触摸：先脉冲 RST 再探活 ---
                // RST 悬空时触摸时好时坏，必须主动驱动
                // （低约 20ms→高→等 200~300ms，实机口径）。
                if board::TOUCH_RST >= 0 {
                    // 先写电平再切输出，避免方向切换瞬间的毛刺。
                    check(sys::gpio_set_level(board::TOUCH_RST, 0))?;
                    check(sys::gpio_set_direction(
                        board::TOUCH_RST,
                        sys::gpio_mode_t_GPIO_MODE_OUTPUT,
                    ))?;
                    check(sys::gpio_set_level(board::TOUCH_RST, 0))?;
                    std::thread::sleep(std::time::Duration::from_millis(20));
                    check(sys::gpio_set_level(board::TOUCH_RST, 1))?;
                    std::thread::sleep(std::time::Duration::from_millis(250));
                }
                let mut dev_config: sys::i2c_device_config_t = core::mem::zeroed();
                dev_config.dev_addr_length = sys::i2c_addr_bit_len_t_I2C_ADDR_BIT_LEN_7;
                dev_config.device_address = board::TOUCH_I2C_ADDR as u16;
                dev_config.scl_speed_hz = I2C_FREQ_HZ;
                let mut dev: sys::i2c_master_dev_handle_t = ptr::null_mut();
                check(sys::i2c_master_bus_add_device(bus, &dev_config, &mut dev))?;
                // 探活：固件版本 + 能力（maxX/maxY/maxTouches）。
                // 读不到多半是板子身份不对（扫到 0x3B 是旧板系）
                // 或 RST 时序问题，报错降级不要假装触摸可用。
                let mut fw = [0u8; 1];
                read_reg(dev, 0x0000, &mut fw)?;
                let mut caps = [0u8; 5];
                read_reg(dev, 0x0005, &mut caps)?;
                let max_x = u16::from_be_bytes([caps[0], caps[1]]);
                let max_y = u16::from_be_bytes([caps[2], caps[3]]);
                let max_touches = caps[4].clamp(1, 5);
                log::info!(
                    "touch: ST77922 fw={} max={}x{} points={}",
                    fw[0],
                    max_x,
                    max_y,
                    max_touches
                );
                (dev, max_touches)
            };

            log::info!(
                "touch: I2C addr {:#04x} SDA={} SCL={} {}kHz, INT GPIO{} neg-edge",
                board::TOUCH_I2C_ADDR,
                board::TOUCH_SDA,
                board::TOUCH_SCL,
                I2C_FREQ_HZ / 1000,
                board::TOUCH_INT
            );
            Ok(Self {
                bus,
                #[cfg(not(feature = "board-jc4832"))]
                io,
                #[cfg(not(feature = "board-jc4832"))]
                tp,
                #[cfg(feature = "board-jc4832")]
                dev,
                #[cfg(feature = "board-jc4832")]
                max_touches,
                _int_pin: pin,
                last_seen_edges: INT_EDGE_COUNT.load(Ordering::Relaxed),
            })
        }
    }

    /// INT 自上次调用以来是否有新下降沿（触摸脉冲到达）。
    /// 注意一次按压有 20~30 个脉冲，这个信号只说明「该读 I2C 了」。
    pub fn int_edge_pending(&mut self) -> bool {
        let now = INT_EDGE_COUNT.load(Ordering::Relaxed);
        let pending = now != self.last_seen_edges;
        self.last_seen_edges = now;
        if pending {
            // esp-idf-hal 每次中断后自动禁用 ISR，必须在
            // 非 ISR 上下文重新 enable，否则只有第一下有
            // 边沿计数（其 gpio.rs 文档明说）。
            if let Some(pin) = self._int_pin.as_mut() {
                if let Err(e) = pin.enable_interrupt() {
                    log::warn!("touch: INT re-enable failed: {e:?}");
                }
            }
            log::debug!(
                "touch: INT edge count={now} level={}",
                if self.int_is_high() { "high" } else { "low" }
            );
        }
        pending
    }

    pub fn int_edge_count(&self) -> u32 {
        INT_EDGE_COUNT.load(Ordering::Relaxed)
    }

    /// 轮询读一个触摸点。无触摸返回 Ok(None)。
    /// 分支 B（INT 不可用）时事件循环按 200ms 间隔调这个。
    pub fn poll(&mut self) -> Result<Option<TouchPoint>> {
        #[cfg(not(feature = "board-jc4832"))]
        unsafe {
            check(sys::esp_lcd_touch_read_data(self.tp))?;
            let mut points: [sys::esp_lcd_touch_point_data_t; 1] = core::mem::zeroed();
            let mut count: u8 = 0;
            check(sys::esp_lcd_touch_get_data(
                self.tp,
                points.as_mut_ptr(),
                &mut count,
                1,
            ))?;
            if count == 0 {
                Ok(None)
            } else {
                Ok(Some(TouchPoint {
                    x: points[0].x,
                    y: points[0].y,
                    strength: points[0].strength,
                    area: 1,
                    points: count,
                }))
            }
        }
        #[cfg(feature = "board-jc4832")]
        unsafe {
            // 状态寄存器 bit3=有坐标；无坐标不读报告块。
            let mut info = [0u8; 1];
            read_reg(self.dev, 0x0010, &mut info)?;
            // INT 拉低是独立证据：info bit3 没置位但 INT 低时
            // 仍读报告块，不让状态位单点故障吞掉触摸。
            if info[0] & 0x08 == 0 && self.int_is_high() {
                return Ok(None);
            }
            // 报告块必须整块一次读完（部分读留旧点）：
            // 每点 8B [valid:1|rsvd:1|xh:6] xl yh yl area
            // intensity rsvd rsvd，坐标与显示 1:1 只 clamp。
            let mut report = [0u8; 40];
            let len = self.max_touches as usize * 8;
            read_reg(self.dev, 0x0014, &mut report[..len])?;
            // 数有效点数（多点是排线受压幽灵特征之一），
            // 坐标取第一个有效点（与旧行为一致）。
            let mut first: Option<TouchPoint> = None;
            let mut points = 0u8;
            for chunk in report[..len].chunks_exact(8) {
                if chunk[0] & 0x80 != 0 {
                    points += 1;
                    if first.is_none() {
                        let x = ((chunk[0] as u16 & 0x3F) << 8) | chunk[1] as u16;
                        let y = ((chunk[2] as u16) << 8) | chunk[3] as u16;
                        first = Some(TouchPoint {
                            x: x.min(board::LCD_WIDTH - 1),
                            y: y.min(board::LCD_HEIGHT - 1),
                            strength: chunk[5] as u16,
                            area: chunk[4],
                            points: 0, // 下面回填总数
                        });
                    }
                }
            }
            Ok(first.map(|mut p| {
                p.points = points;
                p
            }))
        }
    }

    /// INT 当前电平是否为高（入睡前检查：低电平会立即唤醒，
    /// 方案书 §5.3 分支 A 第 3 条）。
    // 轮询兜底与入睡前检查共用。
    pub fn int_is_high(&self) -> bool {
        unsafe { sys::gpio_get_level(board::TOUCH_INT) == 1 }
    }
}

impl Drop for Touch<'_> {
    fn drop(&mut self) {
        unsafe {
            #[cfg(not(feature = "board-jc4832"))]
            {
                let _ = sys::esp_lcd_touch_del(self.tp);
                let _ = sys::esp_lcd_panel_io_del(self.io);
            }
            #[cfg(feature = "board-jc4832")]
            {
                let _ = sys::i2c_master_bus_rm_device(self.dev);
            }
            let _ = sys::i2c_del_master_bus(self.bus);
        }
    }
}

/// ST77922 触摸读寄存器：16 位大端地址 + repeated-start 读
/// （i2c_master_transmit_receive 即此语义）。8 位地址读会
/// 误返 info 块，不要用。
#[cfg(feature = "board-jc4832")]
unsafe fn read_reg(dev: sys::i2c_master_dev_handle_t, reg: u16, buf: &mut [u8]) -> Result<()> {
    let addr = reg.to_be_bytes();
    check(sys::i2c_master_transmit_receive(
        dev,
        addr.as_ptr(),
        addr.len(),
        buf.as_mut_ptr(),
        buf.len(),
        100,
    ))
}

// SAFETY: Touch 持有 I2C/面板 IO 原始句柄与 INT PinDriver。
// 采样线程独占所有权（主循环只经 TouchSampler 的队列/
// 原子量通信），句柄从不在两线程并发使用；ISR 回调只做
// 原子计数。生命周期 'd 绑 peripherals 引脚，固件主循环
// 永不返回、peripherals 永不 drop，spawn 时延长为
// 'static 不会悬垂。
unsafe impl Send for Touch<'_> {}

/// 采样周期：4ms（触摸芯片报告率量级）。旧路径主循环
/// 约 20ms 一采样且渲染/flush 阻塞 100ms+ 期间零采样，
/// 短点按整段丢失、按下稳定确认还要再等一圈——真机
/// 「触摸不灵敏」主因。独立线程采样后主循环只消费
/// 队列，阻塞期间样本带时间戳排队不丢。
const SAMPLE_PERIOD_MS: u64 = 4;
/// 队列上限：门控后静止几乎不入队，256 条足够覆盖
/// 秒级阻塞（滑动轨迹）；满了丢最旧（保最新状态）。
const SAMPLE_QUEUE_CAP: usize = 256;

/// 独立采样线程的消费端，接口与旧 Touch 同形
/// （int_edge_pending/int_edge_count），poll 换成带
/// 采样时间戳的 next_sample：去抖/手势判定用采样
/// 时刻而非主循环消费时刻，阻塞后批量消费不压缩
/// 时间轴（冷却/抬起确认口径不变）。
type SampleQueue = Arc<Mutex<VecDeque<(u64, Option<TouchPoint>)>>>;

pub struct TouchSampler {
    queue: SampleQueue,
    /// 最新点打包：bit31 有效，x<<16|y。阻塞联网期间
    /// 取消键判定读它，不与采样线程抢 I2C。
    latest: Arc<AtomicU32>,
    edge_pending: Arc<AtomicBool>,
    edge_count: Arc<AtomicU32>,
}

impl TouchSampler {
    pub fn spawn(mut touch: Touch<'static>, start: Instant) -> Self {
        let queue = Arc::new(Mutex::new(VecDeque::new()));
        let latest = Arc::new(AtomicU32::new(0));
        let edge_pending = Arc::new(AtomicBool::new(false));
        let edge_count = Arc::new(AtomicU32::new(0));
        let (q, l, e, c) = (
            queue.clone(),
            latest.clone(),
            edge_pending.clone(),
            edge_count.clone(),
        );
        let spawned = std::thread::Builder::new()
            .name("touch-sample".into())
            .stack_size(8192)
            .spawn(move || {
                // 优先级 3：高于主任务（1）保证渲染/flush
                // 阻塞期间照常采样，低于 Wi-Fi/系统任务；
                // std 线程默认优先级 5 没必要。真正治
                // task_wdt 的是下面 vTaskDelay 阻塞让出
                // CPU 给 IDLE，降优先级只是不抢系统任务。
                // SAFETY: NULL = 当前任务，3 在合法范围内。
                unsafe { sys::vTaskPrioritySet(core::ptr::null_mut(), 3) };
                let mut gate = reader_core::SampleGate::new();
                let mut last_warn: Option<Instant> = None;
                // 幽灵特征日志：报点段起止与元数据，
                // 短段（<30ms）多半幽灵，真机复现时对表。
                let mut press_start: Option<(u64, TouchPoint)> = None;
                loop {
                    if touch.int_edge_pending() {
                        e.store(true, Ordering::Relaxed);
                    }
                    c.store(touch.int_edge_count(), Ordering::Relaxed);
                    let now_ms = start.elapsed().as_millis() as u64;
                    let sample = match touch.poll() {
                        Ok(point) => point,
                        Err(err) => {
                            if last_warn.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
                                log::warn!("touch poll failed: {err:?} (rate-limited)");
                                last_warn = Some(Instant::now());
                            }
                            None
                        }
                    };
                    match (press_start, sample) {
                        (None, Some(p)) => press_start = Some((now_ms, p)),
                        (Some((t0, p0)), None) => {
                            let dur = now_ms.saturating_sub(t0);
                            if dur < 30 || p0.points > 1 || p0.area == 0 || p0.strength == 0 {
                                log::info!(
                                    "touch ghost? dur={}ms x={} y={} area={} intensity={} points={}",
                                    dur, p0.x, p0.y, p0.area, p0.strength, p0.points
                                );
                            }
                            press_start = None;
                        }
                        _ => {}
                    }
                    l.store(
                        sample.map_or(0, |p| 0x8000_0000 | ((p.x as u32) << 16) | p.y as u32),
                        Ordering::Relaxed,
                    );
                    if gate.should_push(now_ms, sample.map(|p| (p.x, p.y))) {
                        if let Ok(mut queue) = q.lock() {
                            if queue.len() >= SAMPLE_QUEUE_CAP {
                                queue.pop_front();
                            }
                            queue.push_back((now_ms, sample));
                        }
                    }
                    // 必须 vTaskDelay 阻塞：std sleep(4ms)
                    // 在 100Hz tick 下忙等不让出，饿死
                    // IDLE0 触发 task_wdt（真机每 5 秒）。
                    crate::util::freertos_delay_ms(SAMPLE_PERIOD_MS as u32);
                }
            });
        if let Err(err) = spawned {
            log::error!("touch sampler thread spawn failed: {err:?}");
        }
        Self {
            queue,
            latest,
            edge_pending,
            edge_count,
        }
    }

    pub fn int_edge_pending(&mut self) -> bool {
        self.edge_pending.swap(false, Ordering::Relaxed)
    }

    pub fn int_edge_count(&self) -> u32 {
        self.edge_count.load(Ordering::Relaxed)
    }

    /// 队列里是否有待消费采样（主循环据此跳过节拍
    /// 睡眠、快速排空阻塞期间积压）。
    pub fn has_pending(&self) -> bool {
        self.queue.lock().is_ok_and(|q| !q.is_empty())
    }

    /// 取下一个采样（采样时刻 ms + 点）。队列空时返回
    /// 当前时刻的空读，主循环 tick/长按判定照常推进。
    pub fn next_sample(&mut self, now_ms: u64) -> (u64, Option<TouchPoint>) {
        self.queue
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or((now_ms, None))
    }

    /// 最新触摸点（阻塞流程取消键判定用）。
    pub fn latest_point(&self) -> Option<TouchPoint> {
        let packed = self.latest.load(Ordering::Relaxed);
        (packed & 0x8000_0000 != 0).then_some(TouchPoint {
            x: (packed >> 16) as u16 & 0x7FFF,
            y: packed as u16,
            strength: 0,
            area: 1,
            points: 1,
        })
    }
}
