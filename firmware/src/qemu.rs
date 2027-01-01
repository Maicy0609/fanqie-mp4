//! QEMU 轻量冒烟 stub（`--features qemu`，docs/qemu.md）。
//!
//! Espressif QEMU 的 esp32s3 machine 没有 GP-SPI/I2C/LEDC/SDMMC
//! （新版 SDMMC 成熟度未验证）/Wi-Fi 模型，板级外设在模拟器里
//! 不存在。本模块只在 qemu feature 下编译，给 main 提供与真机
//! 同形的替身：
//! - 显示不在这里：display 模块 qemu 分支走 esp_lcd_qemu_rgb
//!   虚拟 RGB 面板，帧缓冲/render 与真机共用。
//! - 触摸：串口注入。UART0 控制台输入一行命令，合成一个
//!   TouchPoint 喂给 main 现有分发，不长第二套导航。
//! - 背光：空操作（LEDC 无模型），只记百分比。
//! - SD 卡 / Wi-Fi：main 在 qemu 下直接跳过（无卡降级路径、
//!   wifi_service=None），不构造真驱动。
//!
//! 串口命令（每行一条，回车结束）：
//!   n            阅读屏下一页（合成点按右热区 280,240）
//!   p            阅读屏上一页（40,240）
//!   m            阅读屏中间热区（160,240，进目录）
//!   t <x> <y>    任意坐标点按（设置/Wi-Fi/键盘屏靠它点）
//!   help         打印命令表
//! 坐标越界会被钳到屏内。注入点 strength 固定 1。

use std::io::Read;
use std::sync::mpsc::{channel, Receiver};

use crate::board;
use crate::touch::TouchPoint;
use crate::util::Result;

/// 触摸替身：后台线程读 stdin（UART0 控制台）逐行解析命令，
/// 合成点按经 channel 送到 poll()。读线程阻塞在 read 上，
/// 不占主循环；stdin EOF 时线程退出，poll 永远返回无触摸。
pub struct QemuTouch {
    rx: Receiver<TouchPoint>,
    injected: u32,
}

impl QemuTouch {
    pub fn new() -> Self {
        // ESP-IDF 默认 stdin 不接 UART 驱动、read 永远等不到
        // 输入（QEMU 实测注入无反应）。装 UART0 驱动并把 VFS
        // stdin 切到驱动路径，日志输出不受影响。
        unsafe {
            use esp_idf_svc::sys;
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
        let (tx, rx) = channel::<TouchPoint>();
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
                                handle_command(line.trim(), &tx);
                            }
                            line.clear();
                        } else if line.len() < 64 {
                            line.push(ch);
                        }
                    }
                }
            }
        });
        log::info!("qemu touch stub: serial injection ready (n/p/m/t x y/help)");
        Self { rx, injected: 0 }
    }

    /// 与真机 Touch::int_edge_pending 同形：QEMU 无 INT，
    /// 有待处理注入点时为 true（不消费，poll 才取走——
    /// channel 无 peek，这里用注入计数近似，恒 false 也无妨，
    /// main 只拿它打 debug 日志）。
    pub fn int_edge_pending(&mut self) -> bool {
        false
    }

    pub fn int_edge_count(&self) -> u32 {
        self.injected
    }

    pub fn has_pending(&self) -> bool {
        false
    }

    pub fn next_sample(&mut self, now_ms: u64) -> (u64, Option<TouchPoint>) {
        (now_ms, self.poll().ok().flatten())
    }

    pub fn latest_point(&mut self) -> Option<TouchPoint> {
        self.poll().ok().flatten()
    }

    pub fn poll(&mut self) -> Result<Option<TouchPoint>> {
        match self.rx.try_recv() {
            Ok(point) => {
                self.injected += 1;
                Ok(Some(point))
            }
            Err(_) => Ok(None),
        }
    }
}

fn send(tx: &std::sync::mpsc::Sender<TouchPoint>, x: u16, y: u16) {
    let point = TouchPoint {
        x: x.min(board::LCD_WIDTH - 1),
        y: y.min(board::LCD_HEIGHT - 1),
        strength: 1,
        area: 1,
        points: 1,
    };
    log::info!("qemu inject tap x={} y={}", point.x, point.y);
    let _ = tx.send(point);
}

fn handle_command(cmd: &str, tx: &std::sync::mpsc::Sender<TouchPoint>) {
    let mut parts = cmd.split_whitespace();
    match parts.next() {
        Some("n") => send(tx, 280, 240),
        Some("p") => send(tx, 40, 240),
        Some("m") => send(tx, 160, 240),
        Some("t") => {
            let x = parts.next().and_then(|v| v.parse::<u16>().ok());
            let y = parts.next().and_then(|v| v.parse::<u16>().ok());
            match (x, y) {
                (Some(x), Some(y)) => send(tx, x, y),
                _ => log::warn!("qemu inject: usage: t <x> <y>"),
            }
        }
        Some("help") => {
            log::info!(
                "qemu inject commands: n=next page, p=prev page, m=menu zone, t <x> <y>=tap, help"
            );
        }
        Some(other) => log::warn!("qemu inject: unknown command {other:?} (try help)"),
        None => {}
    }
}

/// 背光替身：LEDC 在 QEMU esp32s3 无模型，空操作只记状态，
/// 接口与真机 Backlight 对齐（new/set_percent/percent/off）。
pub struct QemuBacklight {
    percent: u8,
    permille: u16,
}

impl QemuBacklight {
    pub fn new() -> Result<Self> {
        log::info!("qemu backlight stub: LEDC not modelled, no-op");
        Ok(Self {
            percent: 0,
            permille: 0,
        })
    }

    pub fn set_percent(&mut self, percent: u8) -> Result<()> {
        self.set_permille(u16::from(percent.min(100)) * 10)
    }

    pub fn set_permille(&mut self, permille: u16) -> Result<()> {
        self.permille = permille.min(1000);
        self.percent = (self.permille / 10) as u8;
        Ok(())
    }

    pub fn permille(&self) -> u16 {
        self.permille
    }

    pub fn percent(&self) -> u8 {
        self.percent
    }

    pub fn off(&mut self) -> Result<()> {
        self.percent = 0;
        self.permille = 0;
        Ok(())
    }
}
