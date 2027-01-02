//! 显示：320×480 QSPI 自绘刷新。默认旧板 AXS15231B 整帧条带
//! （方案书 §5.1/§5.2）；feature `board-jc4832` 新板 ST77922
//! 真窗口局部刷新（脏区 diff + x 4 对齐，docs/st77922-port.md）。
//!
//! ## ST77922（board-jc4832）要点
//!
//! - 乐鑫官方组件 espressif/esp_lcd_st77922 v2.1.1，QSPI
//!   spi_mode=0（旧板 mode 3 别混）、40MHz、cmd_bits=32；
//! - disp_on_off **正常语义**（true=开），与 AXS15231B 反转
//!   相反，set_display_on() 按 feature 分别封装；
//! - draw_bitmap 发 CASET/RASET 真窗口，约束 x_start/x_end
//!   4 像素对齐；flush_full_frame() 在新板走脏区窗口推送
//!   （reader_core::dirty），脏区 ≥60% 全屏自动整帧；
//! - 组件默认 init 表是 532×300 面板不能用，已填厂家
//!   63 条板级表（BOARD_INIT_CMDS，来源见其注释），
//!   点屏效果待 Maicy 真机验证；
//! - TE=GPIO42：init 后发 TEON(0x35) 并探测边沿，探测到
//!   才等 TE 边沿再刷（防撕裂），极性/脉宽待实测；
//! - 组件未实现 disp_sleep，SLPIN/SLPOUT 走 raw 命令
//!   （set_sleep）；禁止发 DTSB(0x4F)（RESX=EN 同网）。
//!
//! ## 已知坑（写代码前必读，全部来自方案书 §5.1/§5.2）
//!
//! 1. **组件默认初始化表同板黑屏**：`espressif/esp_lcd_axs15231b`
//!    的默认 init 表针对另一块屏、以 0x22 ALLPOFF 结尾，本板实测
//!    黑屏。必须经 `vendor_config.init_cmds` 换 Guition 板级寄存器表。
//!    旧板板级表仍是 TODO 空占位（见 BOARD_INIT_CMDS），
//!    **不要编造寄存器值**；新板已填厂家 63 条表。占位为空时驱动走默认表，
//!    预期黑屏——这是已知状态，不是 bug 排查方向。
//! 2. **`disp_on_off` 语义反转**：截至 v2.1.1~1，传 `false` 才是
//!    开屏、传 `true` 关屏。组件 README 示例写的 `true` 不可照抄。
//!    本模块 set_display_on() 已把反转封装掉，调用方用正常语义。
//! 3. **QSPI 只支持整帧/整宽条带刷新**：draw_bitmap 不发 RASET，
//!    y_start=0 发 RAMWR、非 0 发 RAMWRC 续写。脏矩形局部刷新
//!    不支持，像素会落到错误行。flush_full_frame() 按整宽条带
//!    自上而下连续发送，y_gap 保持 0，不要调 set_gap。
//! 4. **max_transfer_sz 设 20~60 行**（本模块 40 行 = 25.6KB）：
//!    驱动把 PSRAM 帧缓冲分块 memcpy 到内部 SRAM 临时缓冲再 DMA，
//!    设成整帧会让 SRAM 临时缓冲分配失败。队列深度 2~4。
//! 5. 帧缓冲放 PSRAM（307,200B）。默认路径 CPU 拷贝天然 cache
//!    一致，不需要手动 esp_cache_msync；只有改 PSRAM 直 DMA 时
//!    才须 msync + 对齐，别顺手「优化」。
//! 6. 颜色异常先查 RGB565 字节序（见 FrameBuffer::set_pixel 注释），
//!    再查 rgb_ele_order / MADCTL。90°/270° 硬件旋转本板无效。
//! 7. RST 与 EN 同网，reset_gpio_num = -1，panel_reset 只发软件复位。
//! 8. TE 防撕裂第一版不用（须 init 表加 TEON 0x35 + GPIO38 中断）。
//!
//! 配置结构体手填说明：AXS15231B_PANEL_BUS_QSPI_CONFIG /
//! AXS15231B_PANEL_IO_QSPI_CONFIG 是 C 宏，bindgen 翻不了，
//! 这里按宏展开的字段逐项填。字段值依据组件 README 的 QSPI 示例
//! （https://components.espressif.com/components/espressif/esp_lcd_axs15231b/versions/2.1.1~1/readme）
//! 与同类 QSPI 面板宏的通用展开。已对表组件头文件
//! esp_lcd_axs15231b.h（managed_components 中 v2.1.1~1）：
//! AXS15231B_PANEL_BUS_QSPI_CONFIG 只填 sclk/data0~3/max_transfer_sz，
//! AXS15231B_PANEL_IO_QSPI_CONFIG 为 dc=-1、spi_mode=3、pclk=40MHz、
//! lcd_cmd_bits=32、lcd_param_bits=8、quad_mode=true，本模块一致；
//! 唯一有意偏离是 trans_queue_depth：宏为 10，这里按坑 4 取 4。

use core::ptr;

use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

/// 条带行数：max_transfer_sz 与之匹配，60 行=38.4KB/条带。
#[cfg_attr(feature = "qemu", allow(dead_code))]
pub const STRIP_ROWS: u16 = 60;
/// SPI 像素时钟。新板 ST77922 60MHz：同板 ES3C35P 的
/// LovyanGFX 配置默认 60MHz、80MHz 数据损坏（社区实测，
/// registry.piolabs.com/libraries/jasonbolbach/ES3C35P）；
/// 整帧纯传输 307200B quad 约 10.2ms。旧板保持 40MHz。
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
const PCLK_HZ: u32 = 60_000_000;
#[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
const PCLK_HZ: u32 = 40_000_000;

/// ST77922 TE 边沿计数（ISR 只做原子加一）。
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
static TE_EDGE_COUNT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
extern "C" fn te_isr(_arg: *mut core::ffi::c_void) {
    TE_EDGE_COUNT.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
}

// 配色统一走 reader_core::Theme token（Material You 浅/深），
// Display.theme 持有当前主题，各屏禁止硬编码颜色。

/// 板级初始化命令表。
///
/// 新板（board-jc4832）：厂家 63 条 ST77922 init 表的事实
/// 数值（cmd/data/delay_ms），自写 Rust 表。数值来源：
/// ES3C35P（HMX035CTFT-001，320×480）厂家出厂演示固件
/// 中的 init 表（app offset 0xb3ec4，63 条），经社区
/// bring-up 记录转录核对：
/// https://git.baumann.gr/adebaumann/ES3C35P/src/commit/95ff9588b0a38a8a87447c8d16c63ff20cdccc68/uartterm/st77922_init.h
/// 该仓库未标注许可证、厂家固件为专有资料——这里只取
/// 寄存器事实数值（互操作必需的硬件参数），不抄其代码
/// 结构/注释；表结构与发送路径为本工程自写，经乐鑫
/// esp_lcd_st77922 组件 vendor_config.init_cmds 传入。
/// 收尾含 CASET 0..319 / RASET 0..479、INVON(0x21)、
/// SLPOUT(0x11)+120ms、DISPON(0x29)、RAMWR(0x2C)、
/// COLMOD(0x3A)=0x01、MADCTL(0x36)=0x00、TEON(0x35)=1。
/// 注意 probe_te() 之后还会发 TEON 参数 0（V-blanking
/// 模式），与表内 0x01 的最终 TE 模式以真机实测为准。
///
/// 旧板（默认）：仍为空占位，驱动回退组件默认表、预期
/// 黑屏（模块头坑 1），禁止凭同类屏数值填充。
///
/// 结构体形状（两组件同形，已对表组件头）：
/// `{ cmd: c_int, data: *const c_void, data_bytes: usize, delay_ms: c_uint }`。
/// 外层包一层是因为结构体含裸指针、本身不是 Sync；
/// 表与 data 都是 'static 只读数据，手动 impl Sync
/// 把这条只读不变式写明。
#[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
type InitCmd = sys::axs15231b_lcd_init_cmd_t;
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
type InitCmd = sys::st77922_lcd_init_cmd_t;
#[cfg(not(feature = "qemu"))]
struct InitCmds(&'static [InitCmd]);
// SAFETY: 表与 data 指向的字节数组都是 'static 只读数据，
// 驱动只在 panel_init 期间读取，不会通过该指针写入。
#[cfg(not(feature = "qemu"))]
unsafe impl Sync for InitCmds {}
/// 构造一条 init 命令（data 须为 'static 字节数组）。
/// 旧板表为空、不用此函数，故只在新板编译。
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
const fn cmd(cmd: i32, data: &'static [u8], delay_ms: u32) -> InitCmd {
    InitCmd {
        cmd,
        data: data.as_ptr() as *const core::ffi::c_void,
        data_bytes: data.len(),
        delay_ms,
    }
}
#[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
static BOARD_INIT_CMDS: InitCmds = InitCmds(&[]);
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
#[rustfmt::skip] // 一行一条，与厂家表逐条对照审计
static BOARD_INIT_CMDS: InitCmds = InitCmds(&[
    cmd(0xF1, &[0x00], 0),
    cmd(0x60, &[0x00, 0x00, 0x00], 0),
    cmd(0x65, &[0x80], 0),
    cmd(0x79, &[0x06], 0),
    cmd(0x7B, &[0x00, 0x08, 0x08], 0),
    cmd(0x80, &[0x55, 0x62, 0x2F, 0x17, 0xF0, 0x52, 0x70, 0xD2, 0x52, 0x62, 0xEA], 0),
    cmd(0x81, &[0x26, 0x52, 0x72, 0x27], 0),
    cmd(0x84, &[0x92, 0x25], 0),
    cmd(0x87, &[0x10, 0x10, 0x58, 0x00, 0x02, 0x3A], 0),
    cmd(0x88, &[0x00, 0x00, 0x2C, 0x10, 0x04, 0x00, 0x00, 0x00, 0x01, 0x01, 0x01, 0x01, 0x01, 0x00, 0x06], 0),
    cmd(0x89, &[0x00, 0x00, 0x00], 0),
    cmd(0x8A, &[0x13, 0x00, 0x2C, 0x00, 0x00, 0x2C, 0x10, 0x10, 0x00, 0x3E, 0x19], 0),
    cmd(0x8B, &[0x15, 0xB1, 0xB1, 0x44, 0x96, 0x2C, 0x10, 0x97, 0x8E], 0),
    cmd(0x8C, &[0x1D, 0xB1, 0xB1, 0x44, 0x96, 0x2C, 0x10, 0x50, 0x0F, 0x01, 0xC5, 0x12, 0x09], 0),
    cmd(0x8D, &[0x0C], 0),
    cmd(0x8E, &[0x33, 0x01, 0x0C, 0x13, 0x01, 0x01], 0),
    cmd(0xB3, &[0x00, 0x30], 0),
    cmd(0xF1, &[0x00], 0),
    cmd(0x71, &[0xD0], 0),
    cmd(0x66, &[0x02, 0x3F], 0),
    cmd(0xBE, &[0x26, 0x00, 0x9D], 0),
    cmd(0x70, &[0x01, 0xA6, 0x11, 0x40, 0xE0, 0x00, 0x11, 0x60, 0x11, 0x00, 0x00, 0x1A], 0),
    cmd(0x90, &[0x04, 0x04, 0x55, 0x74, 0x00, 0x40, 0x43, 0x2D, 0x2D], 0),
    cmd(0x91, &[0x04, 0x04, 0x55, 0x75, 0x00, 0x40, 0x42, 0x2D, 0x2D], 0),
    cmd(0x92, &[0x04, 0x44, 0x55, 0xC0, 0x06, 0x00, 0x07, 0x05, 0x90, 0x2D], 0),
    cmd(0x93, &[0x04, 0x43, 0x11, 0x00, 0x00, 0x00, 0x00, 0x05, 0x90, 0x2D], 0),
    cmd(0x94, &[0x00, 0x00, 0x00, 0x00, 0x00, 0x00], 0),
    cmd(0x95, &[0x96, 0x16, 0x00, 0x00, 0xFF], 0),
    cmd(0x96, &[0x44, 0x53, 0x03, 0x12, 0x23, 0x24, 0x06, 0x05, 0x9A, 0x2D, 0x00, 0x44], 0),
    cmd(0x97, &[0x44, 0x53, 0x47, 0x56, 0x20, 0x20, 0x02, 0x01, 0x9A, 0x2D, 0x00, 0x44], 0),
    cmd(0xBA, &[0x55, 0x9A, 0x2D, 0x9A, 0x2D], 0),
    cmd(0x9A, &[0x40, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00], 0),
    cmd(0x9B, &[0x00, 0x00, 0x06, 0x00, 0x00, 0x00, 0x00], 0),
    cmd(0x9C, &[0x5C, 0x12, 0x00, 0x00, 0x10, 0x12, 0x00, 0x00, 0x10, 0x02, 0x00, 0x00, 0x00], 0),
    cmd(0x9D, &[0x8A, 0x51, 0x00, 0x00, 0x00, 0x80, 0x1E, 0x01], 0),
    cmd(0x9E, &[0x51, 0x00, 0x00, 0x00, 0x80, 0x1E, 0x01], 0),
    cmd(0xB4, &[0x1D, 0x1C, 0x1E, 0x0B, 0x14, 0x02, 0x13, 0x09, 0x1E, 0x00, 0x1E, 0x10], 0),
    cmd(0xB5, &[0x1D, 0x1C, 0x1E, 0x0A, 0x15, 0x03, 0x11, 0x08, 0x1E, 0x01, 0x1E, 0x12], 0),
    cmd(0xB6, &[0x77, 0x77, 0x00, 0x0A, 0xFF, 0x0A, 0xFF], 0),
    cmd(0x86, &[0xC6, 0x04, 0xB1, 0x02, 0x58, 0x12, 0x58, 0x0C, 0x13, 0x01, 0xA5, 0x00, 0xA5, 0xA5], 0),
    cmd(0xB7, &[0x07, 0x0A, 0x0E, 0x06, 0x05, 0x03, 0x2B, 0x03, 0x03, 0x42, 0x07, 0x10, 0x10, 0x2E, 0x3F, 0x0D], 0),
    cmd(0xB8, &[0x07, 0x0A, 0x0D, 0x05, 0x05, 0x02, 0x2B, 0x02, 0x03, 0x42, 0x06, 0x10, 0x0F, 0x2E, 0x3F, 0x0D], 0),
    cmd(0xB9, &[0x23, 0x23], 0),
    cmd(0xBF, &[0x10, 0x14, 0x14, 0x0B, 0x0B, 0x0B], 0),
    cmd(0xF2, &[0x00], 0),
    cmd(0x73, &[0x04, 0xDA, 0x12, 0x54, 0x47], 0),
    cmd(0x77, &[0x6B, 0x5B, 0xFD, 0xC3, 0xC5], 0),
    cmd(0x7A, &[0x15, 0x27], 0),
    cmd(0x7B, &[0x04, 0x57], 0),
    cmd(0x7E, &[0x01, 0x0E], 0),
    cmd(0xBF, &[0x36], 0),
    cmd(0xE3, &[0x40, 0x40], 0),
    cmd(0xF0, &[0x00], 0),
    cmd(0xD0, &[0x00], 0),
    cmd(0x2A, &[0x00, 0x00, 0x01, 0x3F], 0),
    cmd(0x2B, &[0x00, 0x00, 0x01, 0xDF], 0),
    cmd(0x21, &[], 0),
    cmd(0x11, &[], 120),
    cmd(0x29, &[], 0),
    cmd(0x2C, &[], 0),
    cmd(0x3A, &[0x01], 0),
    cmd(0x36, &[0x00], 0),
    cmd(0x35, &[0x01], 20),
]);

/// PSRAM 帧缓冲：320×480 RGB565。
pub struct FrameBuffer {
    ptr: *mut u16,
    len: usize,
}

impl FrameBuffer {
    pub fn new() -> Result<Self> {
        let len = board::LCD_WIDTH as usize * board::LCD_HEIGHT as usize;
        let bytes = len * core::mem::size_of::<u16>();
        let ptr = unsafe {
            sys::heap_caps_malloc(bytes, sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT) as *mut u16
        };
        if ptr.is_null() {
            log::error!("framebuffer alloc {bytes}B from PSRAM failed");
            return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
        }
        let mut fb = Self { ptr, len };
        fb.fill(reader_core::theme::LIGHT.bg565());
        Ok(fb)
    }

    pub fn as_mut_slice(&mut self) -> &mut [u16] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn fill(&mut self, rgb565: u16) {
        self.as_mut_slice().fill(stored_pixel(rgb565));
    }

    /// 写单个像素。API 层恒为 canonical RGB565；新板帧缓冲
    /// 内部按面板要的大端存放（stored_pixel），flush 只需
    /// memcpy 到 DMA scratch，不再整帧 copy+swap 两遍 PSRAM
    /// 流量（真机 flush 78ms 大头）。blend 经 get/set 读写，
    /// dirty diff 两帧同为大端、相等判定不变。
    pub fn set_pixel(&mut self, x: u16, y: u16, rgb565: u16) {
        if x < board::LCD_WIDTH && y < board::LCD_HEIGHT {
            let idx = y as usize * board::LCD_WIDTH as usize + x as usize;
            unsafe { *self.ptr.add(idx) = stored_pixel(rgb565) }
        }
    }

    pub fn get_pixel(&self, x: u16, y: u16) -> u16 {
        if x < board::LCD_WIDTH && y < board::LCD_HEIGHT {
            stored_pixel(unsafe {
                *self
                    .ptr
                    .add(y as usize * board::LCD_WIDTH as usize + x as usize)
            })
        } else {
            0
        }
    }

    fn as_slice(&self) -> &[u16] {
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }

    /// 按 alpha（0..=255）把 color 混到现有像素上（字形灰度用）。
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: u16, alpha: u16) {
        if x < 0
            || y < 0
            || x >= i32::from(board::LCD_WIDTH)
            || y >= i32::from(board::LCD_HEIGHT)
            || alpha == 0
        {
            return;
        }
        if alpha >= 255 {
            self.set_pixel(x as u16, y as u16, color);
            return;
        }
        let bg = self.get_pixel(x as u16, y as u16);
        // /255 改乘法移位：分子 <= 63*255=16065 时
        // (n*32897)>>23 与 n/255 逐值相等（已穷举核验），
        // 免逐像素三通道软件除法（字形灰度边全走这里）。
        let mix = |fg: u16, bg: u16, shift: u16, mask: u16| -> u16 {
            let f = u32::from((fg >> shift) & mask);
            let b = u32::from((bg >> shift) & mask);
            let n = f * u32::from(alpha) + b * u32::from(255 - alpha);
            (((n * 32897) >> 23) as u16) << shift
        };
        let blended = mix(color, bg, 11, 0x1F) | mix(color, bg, 5, 0x3F) | mix(color, bg, 0, 0x1F);
        self.set_pixel(x as u16, y as u16, blended);
    }

    /// 1px 矩形描边（按钮/输入框/缺字框）。
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: u16) {
        if w <= 0 || h <= 0 {
            return;
        }
        for xx in x..x + w {
            self.blend_pixel(xx, y, color, 255);
            self.blend_pixel(xx, y + h - 1, color, 255);
        }
        for yy in y..y + h {
            self.blend_pixel(x, yy, color, 255);
            self.blend_pixel(x + w - 1, yy, color, 255);
        }
    }

    /// 圆角填充（Material You 大圆角；覆盖率/抗锯齿与 sim
    /// 共用 reader_core::shape，几何不变、只切角）。
    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: u16) {
        // 快路径（像素结果与逐像素 alpha 严格等价，shape
        // 公式可证）：十字区（中带整宽 + 上下带中列）alpha
        // 恒 255，走 fill_rect 行填充；只有四角 r×r 方块
        // 逐像素算覆盖率。逐像素 blend 全域是真机点按延迟
        // 主因之一（140px 磁贴×4 + 描边再扫一遍）。
        let r = radius.clamp(0, w.min(h) / 2);
        if x < 0 || y < 0 {
            for yy in 0..h {
                for xx in 0..w {
                    let a = reader_core::shape::rounded_fill_alpha(xx, yy, w, h, radius);
                    if a > 0 {
                        self.blend_pixel(x + xx, y + yy, color, a);
                    }
                }
            }
            return;
        }
        if r <= 0 {
            if w > 0 && h > 0 {
                self.fill_rect(x.max(0) as u16, y.max(0) as u16, w as u16, h as u16, color);
            }
            return;
        }
        let (xu, yu) = (x.max(0) as u16, y.max(0) as u16);
        // 中带整宽。
        self.fill_rect(
            xu,
            (y + r).max(0) as u16,
            w as u16,
            (h - 2 * r) as u16,
            color,
        );
        // 上下带中列。
        self.fill_rect(
            (x + r).max(0) as u16,
            yu,
            (w - 2 * r) as u16,
            r as u16,
            color,
        );
        self.fill_rect(
            (x + r).max(0) as u16,
            (y + h - r).max(0) as u16,
            (w - 2 * r) as u16,
            r as u16,
            color,
        );
        // 四角逐像素 AA。
        for &(cx, cy) in &[(0, 0), (w - r, 0), (0, h - r), (w - r, h - r)] {
            for yy in cy..cy + r {
                for xx in cx..cx + r {
                    let a = reader_core::shape::rounded_fill_alpha(xx, yy, w, h, radius);
                    if a > 0 {
                        self.blend_pixel(x + xx, y + yy, color, a);
                    }
                }
            }
        }
    }

    /// 圆角 1px 描边（贴圆角边界内侧，抗锯齿同上）。
    pub fn stroke_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: u16) {
        // 快路径（等价）：描边 alpha 非零只在边界 1px 带——
        // 中带只有左右各 1 列、上下带只有首末行中列，其余
        // 只有四角 r×r 逐像素。原来全域逐像素扫 alpha，
        // 99% 是 0 也照算。
        let r = radius.clamp(0, w.min(h) / 2);
        if r <= 0 || w <= 0 || h <= 0 || x < 0 || y < 0 {
            for yy in 0..h {
                for xx in 0..w {
                    let a = reader_core::shape::rounded_stroke_alpha(xx, yy, w, h, radius);
                    if a > 0 {
                        self.blend_pixel(x + xx, y + yy, color, a);
                    }
                }
            }
            return;
        }
        // 中带左右列（alpha 恒 255，shape 公式可证）。
        self.fill_rect(
            x.max(0) as u16,
            (y + r).max(0) as u16,
            1,
            (h - 2 * r) as u16,
            color,
        );
        self.fill_rect(
            (x + w - 1).max(0) as u16,
            (y + r).max(0) as u16,
            1,
            (h - 2 * r) as u16,
            color,
        );
        // 首末行中列。
        self.fill_rect(
            (x + r).max(0) as u16,
            y.max(0) as u16,
            (w - 2 * r) as u16,
            1,
            color,
        );
        self.fill_rect(
            (x + r).max(0) as u16,
            (y + h - 1).max(0) as u16,
            (w - 2 * r) as u16,
            1,
            color,
        );
        for &(cx, cy) in &[(0, 0), (w - r, 0), (0, h - r), (w - r, h - r)] {
            for yy in cy..cy + r {
                for xx in cx..cx + r {
                    let a = reader_core::shape::rounded_stroke_alpha(xx, yy, w, h, radius);
                    if a > 0 {
                        self.blend_pixel(x + xx, y + yy, color, a);
                    }
                }
            }
        }
    }

    /// 填充矩形（自绘 UI 的基础原语）。
    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, rgb565: u16) {
        let x_end = (x + w).min(board::LCD_WIDTH);
        let y_end = (y + h).min(board::LCD_HEIGHT);
        // 整行 slice fill（memset 级），替代逐像素 set_pixel 判界+乘法。
        let width = board::LCD_WIDTH as usize;
        let (x0, x1) = (x as usize, x_end as usize);
        if x0 >= x1 {
            return;
        }
        let fb = self.as_mut_slice();
        for yy in y..y_end {
            let row = yy as usize * width;
            fb[row + x0..row + x1].fill(stored_pixel(rgb565));
        }
    }
}

/// canonical RGB565 ↔ 帧缓冲存放值。新板 ST77922 要大端
/// （2026-12-31 真机实拍定案），存放即大端、swap 是自逆
/// 操作故读写共用；旧板/QEMU 小端直存。
#[inline]
fn stored_pixel(rgb565: u16) -> u16 {
    if cfg!(all(feature = "board-jc4832", not(feature = "qemu"))) {
        rgb565.swap_bytes()
    } else {
        rgb565
    }
}

/// flush 条带 DMA scratch：内部 SRAM + DMA capable 显式分配。
/// 旧 Vec<u16> 条带 25.6KB 超 SPIRAM_MALLOC_ALWAYSINTERNAL
/// 16KB 阈值落 PSRAM，DMA 读 PSRAM + cache 同步是 flush
/// 78ms（理论 quad 传输仅约 15ms）的大头。双缓冲交替：
/// draw_bitmap 的 tx_color 异步排队，下一条带拷贝不能覆盖
/// DMA 正在读的缓冲（旧单缓冲靠 PSRAM 拷贝慢于 DMA 侥幸
/// 不踩，内部拷贝变快后必须双缓冲）。
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
struct DmaScratch {
    ptr: *mut u16,
    len: usize,
}

#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
impl DmaScratch {
    fn new() -> Result<Self> {
        let len = board::LCD_WIDTH as usize * STRIP_ROWS as usize;
        let bytes = len * core::mem::size_of::<u16>();
        let ptr = unsafe {
            sys::heap_caps_malloc(
                bytes,
                sys::MALLOC_CAP_INTERNAL | sys::MALLOC_CAP_DMA | sys::MALLOC_CAP_8BIT,
            ) as *mut u16
        };
        let ptr = if ptr.is_null() {
            // 内部 SRAM 紧张时回退 PSRAM（慢但能跑，不开机失败）。
            log::warn!("display: DMA scratch internal alloc failed, fallback PSRAM");
            unsafe {
                sys::heap_caps_malloc(bytes, sys::MALLOC_CAP_SPIRAM | sys::MALLOC_CAP_8BIT)
                    as *mut u16
            }
        } else {
            ptr
        };
        if ptr.is_null() {
            return Err(sys::EspError::from_infallible::<{ sys::ESP_ERR_NO_MEM }>());
        }
        Ok(Self { ptr, len })
    }

    fn as_mut_slice(&mut self) -> &mut [u16] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
impl Drop for DmaScratch {
    fn drop(&mut self) {
        unsafe { sys::heap_caps_free(self.ptr as *mut core::ffi::c_void) }
    }
}

/// prev 基线同步一个矩形（行拷贝，PSRAM→PSRAM 只拷脏区）。
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
fn sync_prev_rect(prev: &mut FrameBuffer, curr: &FrameBuffer, rect: reader_core::dirty::Rect) {
    let w = board::LCD_WIDTH as usize;
    for y in rect.y..rect.y_end() {
        let row = y as usize * w;
        let x0 = rect.x as usize;
        let x1 = rect.x_end() as usize;
        prev.as_mut_slice()[row + x0..row + x1]
            .copy_from_slice(&curr.as_slice()[row + x0..row + x1]);
    }
}

impl Drop for FrameBuffer {
    fn drop(&mut self) {
        unsafe { sys::heap_caps_free(self.ptr as *mut core::ffi::c_void) }
    }
}

// UI 精简路线：embedded-graphics 自绘，不用 LVGL。
// 页面代码只依赖 DrawTarget，与桌面模拟器共用绘制层；
// 颜色统一 Rgb565，字节序问题集中在 set_pixel 一处处理。
impl embedded_graphics::geometry::OriginDimensions for FrameBuffer {
    fn size(&self) -> embedded_graphics::geometry::Size {
        embedded_graphics::geometry::Size::new(board::LCD_WIDTH as u32, board::LCD_HEIGHT as u32)
    }
}

impl embedded_graphics::draw_target::DrawTarget for FrameBuffer {
    type Color = embedded_graphics::pixelcolor::Rgb565;
    type Error = core::convert::Infallible;

    // 返回类型写全 core::result::Result：本模块的 util::Result<T>
    // 别名只有一个泛型参数（错误固定 EspError），与 trait 签名不符。
    fn draw_iter<I>(&mut self, pixels: I) -> core::result::Result<(), Self::Error>
    where
        I: IntoIterator<Item = embedded_graphics::Pixel<Self::Color>>,
    {
        use embedded_graphics::pixelcolor::IntoStorage;
        for embedded_graphics::Pixel(point, color) in pixels {
            // 先按 i32 判界再转 u16，避免大坐标截断后落回屏内。
            if (0..board::LCD_WIDTH as i32).contains(&point.x)
                && (0..board::LCD_HEIGHT as i32).contains(&point.y)
            {
                self.set_pixel(point.x as u16, point.y as u16, color.into_storage());
            }
        }
        Ok(())
    }
}

pub struct Display {
    #[cfg(not(feature = "qemu"))]
    io: sys::esp_lcd_panel_io_handle_t,
    panel: sys::esp_lcd_panel_handle_t,
    pub framebuffer: FrameBuffer,
    /// 字库（TF 三档 + 内置兜底，见 font 模块）。
    pub fonts: crate::font::Fonts,
    /// 当前主题（Material You 浅/深，token 在 reader-core theme）。
    /// main 启动时按 settings.dark_mode 设置，设置页切换时更新。
    pub theme: reader_core::Theme,
    /// 电量估计百分比（None=未校准，顶栏显示占位）。
    /// main 每次渲染前同步，模型在 reader-core battery。
    pub battery_percent: Option<u8>,
    /// 非阅读屏重绘签名门控（reader-core redraw）：main
    /// render_screen 算签名问 should_draw、flush 成功后
    /// mark_drawn；每个 render_* 入口先 invalidate——
    /// 门控外直接绘制（阅读页/PIN 抖动/阻塞进度）自动
    /// 作废基线，调用方不可能忘记，回到非阅读屏必重绘。
    redraw_gate: reader_core::RedrawGate,
    /// ST77922 脏区刷新：上一帧已推送内容（PSRAM 双缓冲，
    /// 多占 307200B，8MB PSRAM 可承受）。None=尚未整帧
    /// 推送过，下一次 flush 强制整帧。
    #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
    prev_frame: Option<FrameBuffer>,
    /// 条带/窗口推送 DMA scratch 双缓冲（见 DmaScratch）。
    #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
    scratch: [DmaScratch; 2],
    #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
    scratch_idx: usize,
    /// TE 边沿探测结果：探测到才等 TE 再刷（见模块头）。
    #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
    te_active: bool,
    /// 按下反馈快路径：圆环下被盖住的像素备份（rect, pixels），
    /// show_pressed 存、clear_pressed 恢复，只推 36x36 窗口，
    /// 不再为一个圆环整屏软件渲染+整帧 diff（真机延迟主因）。
    pressed_patch: Option<(reader_core::dirty::Rect, Vec<u16>)>,
    /// 最近一次 flush 耗时与脏区面积（触摸延迟埋点，main 读）。
    pub last_flush_ms: u64,
    pub last_dirty_area: u32,
    /// FPS/CPU overlay（右下角，reader-core perf 口径：
    /// FPS=近1秒上屏帧数，CPU=主循环忙闲比）。默认开，
    /// 设置页可关；500ms 采样只推 overlay 小窗口。
    perf: reader_core::PerfMeter,
    perf_enabled: bool,
    perf_sample: reader_core::PerfSample,
    perf_epoch: std::time::Instant,
}

impl Display {
    /// 初始化 QSPI 总线 → panel IO → AXS15231B panel → 开屏。
    /// 背光不在这里开：调用方先 flush 首帧、再开背光，
    /// 避免上电闪白/闪花（深睡唤醒同理，方案书 §5.3）。
    /// QEMU 冒烟：虚拟 RGB 面板（esp_lcd_qemu_rgb，docs/qemu.md）。
    /// 帧缓冲与 render_* 与真机共用，flush 走同一条 draw_bitmap
    /// 条带路径；disp_on_off 该驱动返回 NOT_SUPPORTED，见下。
    #[cfg(feature = "qemu")]
    pub fn new(fonts: crate::font::Fonts) -> Result<Self> {
        unsafe {
            let config = sys::esp_lcd_rgb_qemu_config_t {
                width: board::LCD_WIDTH as u32,
                height: board::LCD_HEIGHT as u32,
                bpp: sys::esp_lcd_rgb_qemu_bpp_t_RGB_QEMU_BPP_16,
            };
            let mut panel: sys::esp_lcd_panel_handle_t = ptr::null_mut();
            check(sys::esp_lcd_new_rgb_qemu(&config, &mut panel))?;
            let mut display = Self {
                panel,
                framebuffer: FrameBuffer::new()?,
                // 字库由 main 在 TF 挂载后加载传入（QEMU 无
                // TF 时自然降级内置兜底，真文字同路径）。
                fonts,
                theme: reader_core::theme::LIGHT,
                battery_percent: None,
                redraw_gate: reader_core::RedrawGate::new(),
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                prev_frame: None,
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                scratch: [DmaScratch::new()?, DmaScratch::new()?],
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                scratch_idx: 0,
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                te_active: false,
                pressed_patch: None,
                last_flush_ms: 0,
                last_dirty_area: 0,
                perf: reader_core::PerfMeter::new(0),
                perf_enabled: true,
                perf_sample: reader_core::PerfSample {
                    fps: 0,
                    cpu_percent: 0,
                },
                perf_epoch: std::time::Instant::now(),
            };
            display.set_display_on(true)?;
            log::info!(
                "display: QEMU virtual RGB panel {}x{} RGB565 (stub, not AXS15231B)",
                board::LCD_WIDTH,
                board::LCD_HEIGHT
            );
            Ok(display)
        }
    }

    #[cfg(not(feature = "qemu"))]
    pub fn new(fonts: crate::font::Fonts) -> Result<Self> {
        if BOARD_INIT_CMDS.0.is_empty() {
            log::warn!(
                "BOARD_INIT_CMDS is empty (TODO): using component default \
                 init table, which does not match this panel (expected dark)"
            );
        }
        unsafe {
            // --- SPI 总线（等价 AXS15231B_PANEL_BUS_QSPI_CONFIG 展开）---
            // 未用引脚必须填 -1，不能留 zeroed 的 0（BOOT 脚）。
            let mut bus: sys::spi_bus_config_t = core::mem::zeroed();
            bus.sclk_io_num = board::LCD_SCLK;
            // data0~3 与 mosi/miso/quadwp/quadhd 是 C union 别名
            // （bindgen 生成 __bindgen_anon_N）：QSPI 只填 dataN，
            // 千万别再给别名填 -1，那会把刚填的 dataN 覆盖掉。
            bus.__bindgen_anon_1.data0_io_num = board::LCD_DATA0;
            bus.__bindgen_anon_2.data1_io_num = board::LCD_DATA1;
            bus.__bindgen_anon_3.data2_io_num = board::LCD_DATA2;
            bus.__bindgen_anon_4.data3_io_num = board::LCD_DATA3;
            bus.data4_io_num = -1;
            bus.data5_io_num = -1;
            bus.data6_io_num = -1;
            bus.data7_io_num = -1;
            bus.max_transfer_sz = board::LCD_WIDTH as i32 * STRIP_ROWS as i32 * 2;
            check(sys::spi_bus_initialize(
                sys::spi_host_device_t_SPI2_HOST,
                &bus,
                // 命名对表 bindings：spi_dma_chan_t 是 spi_common_dma_t
                // 的别名，枚举值带原类型名前缀。
                sys::spi_common_dma_t_SPI_DMA_CH_AUTO,
            ))?;

            // --- Panel IO（等价 AXS15231B_PANEL_IO_QSPI_CONFIG 展开）---
            // QSPI 无 DC 线（命令/数据靠命令字节区分），dc 填 -1；
            // lcd_cmd_bits=32 是 QSPI 命令帧格式（0x02/0x32 + 24bit 地址）。
            // 已对表 AXS15231B_PANEL_IO_QSPI_CONFIG（见模块头），
            // trans_queue_depth 宏为 10、这里按坑 4 取 4。
            let mut io_config: sys::esp_lcd_panel_io_spi_config_t = core::mem::zeroed();
            io_config.cs_gpio_num = board::LCD_CS;
            io_config.dc_gpio_num = -1;
            // AXS15231B QSPI mode 3；ST77922 QSPI mode 0
            // （各自组件 PANEL_IO_QSPI_CONFIG 宏展开，别混）。
            #[cfg(not(feature = "board-jc4832"))]
            {
                io_config.spi_mode = 3;
            }
            #[cfg(feature = "board-jc4832")]
            {
                io_config.spi_mode = 0;
            }
            io_config.pclk_hz = PCLK_HZ;
            io_config.trans_queue_depth = 4;
            io_config.on_color_trans_done = None;
            io_config.user_ctx = ptr::null_mut();
            io_config.lcd_cmd_bits = 32;
            io_config.lcd_param_bits = 8;
            io_config.flags.set_quad_mode(1);

            let mut io: sys::esp_lcd_panel_io_handle_t = ptr::null_mut();
            check(sys::esp_lcd_new_panel_io_spi(
                sys::spi_host_device_t_SPI2_HOST as sys::esp_lcd_spi_bus_handle_t,
                &io_config,
                &mut io,
            ))?;

            // --- Vendor config：板级 init 表 + QSPI 标志 ---
            // 两组件 vendor 结构同形（init_cmds/size/flags.
            // use_qspi_interface），类型不同故 cfg 分支。
            // supports_madctl_mv（ST77922）保持 0：MV 行为跨
            // 模组不保证，旋转走软件（docs/st77922-port.md）。
            #[cfg(not(feature = "board-jc4832"))]
            let mut vendor: sys::axs15231b_vendor_config_t = core::mem::zeroed();
            #[cfg(feature = "board-jc4832")]
            let mut vendor: sys::st77922_vendor_config_t = core::mem::zeroed();
            if BOARD_INIT_CMDS.0.is_empty() {
                vendor.init_cmds = ptr::null();
                vendor.init_cmds_size = 0;
            } else {
                vendor.init_cmds = BOARD_INIT_CMDS.0.as_ptr();
                // init_cmds_size 是 u16；板级 init 表条数远小于 65535。
                vendor.init_cmds_size = BOARD_INIT_CMDS.0.len() as u16;
            }
            vendor.flags.set_use_qspi_interface(1);

            let mut panel_config: sys::esp_lcd_panel_dev_config_t = core::mem::zeroed();
            // RST 与 EN 同网，无法独立复位（两板同）。
            panel_config.reset_gpio_num = board::LCD_RST;
            // rgb_ele_order 与 color_space/rgb_endian 是 C union 别名
            // （bindgen 生成 __bindgen_anon_1），只填 rgb_ele_order。
            panel_config.__bindgen_anon_1.rgb_ele_order =
                sys::lcd_rgb_element_order_t_LCD_RGB_ELEMENT_ORDER_RGB;
            panel_config.bits_per_pixel = 16;
            // vendor_config 字段是 *mut c_void；vendor 活到
            // esp_lcd_new_panel_* 返回为止，驱动在此期间读取。
            panel_config.vendor_config = &mut vendor as *mut _ as *mut core::ffi::c_void;

            let mut panel: sys::esp_lcd_panel_handle_t = ptr::null_mut();
            #[cfg(not(feature = "board-jc4832"))]
            check(sys::esp_lcd_new_panel_axs15231b(
                io,
                &panel_config,
                &mut panel,
            ))?;
            #[cfg(feature = "board-jc4832")]
            check(sys::esp_lcd_new_panel_st77922(
                io,
                &panel_config,
                &mut panel,
            ))?;
            check(sys::esp_lcd_panel_reset(panel))?;
            check(sys::esp_lcd_panel_init(panel))?;

            let mut display = Self {
                io,
                panel,
                framebuffer: FrameBuffer::new()?,
                // 字库由 main 在 TF 挂载后加载传入：恢复阅读
                // 会话分页前就要知道 20/24 档 TF 字库齐不齐
                // （降级判定），不能等 Display 建好才加载。
                fonts,
                theme: reader_core::theme::LIGHT,
                battery_percent: None,
                redraw_gate: reader_core::RedrawGate::new(),
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                prev_frame: None,
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                scratch: [DmaScratch::new()?, DmaScratch::new()?],
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                scratch_idx: 0,
                #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
                te_active: false,
                pressed_patch: None,
                last_flush_ms: 0,
                last_dirty_area: 0,
                perf: reader_core::PerfMeter::new(0),
                perf_enabled: true,
                perf_sample: reader_core::PerfSample {
                    fps: 0,
                    cpu_percent: 0,
                },
                perf_epoch: std::time::Instant::now(),
            };
            #[cfg(feature = "board-jc4832")]
            display.probe_te();
            display.set_display_on(true)?;
            log::info!(
                "display: {} QSPI {}x{} @{}MHz, strip {} rows",
                board::BOARD_NAME,
                board::LCD_WIDTH,
                board::LCD_HEIGHT,
                PCLK_HZ / 1_000_000,
                STRIP_ROWS
            );
            Ok(display)
        }
    }

    /// 开/关屏，调用方按正常语义传参。**两组件语义相反**：
    /// AXS15231B disp_on_off 反转（false=开，模块头坑 2），
    /// ST77922 正常（true=开，组件源码 DISPON/DISPOFF）。
    // qemu 分支 return 后真机代码被 cfg 掉，clippy 看成多余 return。
    #[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
    pub fn set_display_on(&mut self, on: bool) -> Result<()> {
        // 关屏再开后 GRAM 内容不保证与基线一致，作废门控。
        self.redraw_gate.invalidate();
        // QEMU 虚拟面板 disp_on_off 返回 ESP_ERR_NOT_SUPPORTED
        // （组件源码实测），冒烟构建直接空操作。
        #[cfg(feature = "qemu")]
        {
            let _ = on;
            return Ok(());
        }
        #[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
        unsafe {
            check(sys::esp_lcd_panel_disp_on_off(self.panel, !on))?;
        }
        #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
        unsafe {
            check(sys::esp_lcd_panel_disp_on_off(self.panel, on))?;
        }
        #[cfg(not(feature = "qemu"))]
        Ok(())
    }

    /// 切换深色/浅色主题（下一次 render 生效，调用方负责重绘）。
    pub fn set_dark_mode(&mut self, dark_mode: bool) {
        self.theme = reader_core::Theme::from_dark_mode(dark_mode);
    }

    /// 同步电量估计百分比（下一次 render 生效）。
    pub fn set_battery_percent(&mut self, percent: Option<u8>) {
        self.battery_percent = percent;
    }

    /// 非阅读屏门控：本帧签名与已上屏帧相同则返回 false，
    /// 调用方跳过渲染+flush（静态屏零 fill/diff/QSPI 流量）。
    /// 签名口径见 reader-core redraw 与 main 的
    /// screen_signature 审计注释。
    pub fn redraw_needed(&mut self, signature: reader_core::FrameSignature) -> bool {
        self.redraw_gate.should_draw(signature)
    }

    /// 门控帧已成功 flush 上屏：记为新基线。flush 失败
    /// 不许调，下一周期签名比对必然重试。
    pub fn mark_redrawn(&mut self, signature: reader_core::FrameSignature) {
        self.redraw_gate.mark_drawn(signature);
    }

    /// 刷新当前帧。旧板/QEMU：整宽条带自上而下连续发送
    /// （AXS15231B QSPI 唯一正确路径，模块头坑 3）。新板
    /// ST77922：脏区窗口推送（flush_dirty），名字保留是为
    /// 调用方不感知板型——语义是「把帧缓冲推到屏上」。
    #[cfg_attr(
        any(feature = "qemu", feature = "board-jc4832"),
        allow(clippy::needless_return)
    )]
    pub fn flush_full_frame(&mut self) -> Result<()> {
        // 整帧渲染已重写帧缓冲，圆环像素备份失效（圆环若在
        // 帧里由本次渲染决定，不再靠 patch 恢复）。
        self.pressed_patch = None;
        let flush_start = std::time::Instant::now();
        let result = self.flush_full_frame_inner();
        self.last_flush_ms = flush_start.elapsed().as_millis() as u64;
        if result.is_ok() {
            self.perf
                .note_frame(self.perf_epoch.elapsed().as_millis() as u64);
        }
        result
    }

    #[cfg_attr(
        any(feature = "qemu", feature = "board-jc4832"),
        allow(clippy::needless_return)
    )]
    fn flush_full_frame_inner(&mut self) -> Result<()> {
        // QEMU：draw_bitmap 的 update_content 指针由设备模型读
        // guest 内存，PSRAM 帧缓冲读不到（实测全黑）。改拷进
        // 组件专用帧缓冲（0x20000000）再 refresh。
        #[cfg(feature = "qemu")]
        {
            unsafe {
                let mut fb: *mut core::ffi::c_void = ptr::null_mut();
                check(sys::esp_lcd_rgb_qemu_get_frame_buffer(self.panel, &mut fb))?;
                ptr::copy_nonoverlapping(
                    self.framebuffer.ptr as *const u8,
                    fb as *mut u8,
                    self.framebuffer.len * core::mem::size_of::<u16>(),
                );
                check(sys::esp_lcd_rgb_qemu_refresh(self.panel))?;
            }
            return Ok(());
        }
        #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
        {
            return self.flush_dirty();
        }
        #[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
        {
            let width = board::LCD_WIDTH as i32;
            let height = board::LCD_HEIGHT as i32;
            let strip = STRIP_ROWS as i32;
            let base = self.framebuffer.ptr as *const u8;
            let row_bytes = board::LCD_WIDTH as usize * 2;
            let mut y = 0;
            while y < height {
                let y_end = (y + strip).min(height);
                let ptr = unsafe { base.add(y as usize * row_bytes) } as *const core::ffi::c_void;
                unsafe {
                    check(sys::esp_lcd_panel_draw_bitmap(
                        self.panel, 0, y, width, y_end, ptr,
                    ))?;
                }
                y = y_end;
            }
            Ok(())
        }
    }

    /// ST77922：发 TEON(0x35) 并探测 TE(GPIO42) 边沿。
    /// 探测到（100ms 内 ≥2 边沿，60Hz 帧率量级）才启用
    /// wait_te 防撕裂；探测不到（init 表未填/TE 未接/极性
    /// 问题）自动禁用，刷新不被拖慢。极性/脉宽待实测，
    /// 现用双边沿计数，实测后可改单边沿。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    fn probe_te(&mut self) {
        use core::sync::atomic::Ordering;
        unsafe {
            // TEON 参数 0 = 仅 V-blanking 模式（datasheet
            // TE mode，待实测确认本面板行为）。
            let param = [0u8; 1];
            if let Err(e) = check(sys::esp_lcd_panel_io_tx_param(
                self.io,
                0x35,
                param.as_ptr() as *const core::ffi::c_void,
                param.len(),
            )) {
                log::warn!("display: TEON failed {e:?}, TE sync disabled");
                return;
            }
            let mut cfg: sys::gpio_config_t = core::mem::zeroed();
            cfg.pin_bit_mask = 1u64 << board::LCD_TE;
            cfg.mode = sys::gpio_mode_t_GPIO_MODE_INPUT;
            cfg.pull_up_en = sys::gpio_pullup_t_GPIO_PULLUP_DISABLE;
            cfg.pull_down_en = sys::gpio_pulldown_t_GPIO_PULLDOWN_DISABLE;
            cfg.intr_type = sys::gpio_int_type_t_GPIO_INTR_ANYEDGE;
            if check(sys::gpio_config(&cfg)).is_err() {
                log::warn!("display: TE GPIO{} config failed", board::LCD_TE);
                return;
            }
            // ISR service 可能已被 touch 的 PinDriver 装过，
            // 重复安装返回 INVALID_STATE，忽略。关键：装好后
            // 必须通知 esp-idf-hal（set_isr_service_flag_unchecked），
            // 否则 touch 的 enable_interrupt 会再装一次、吃
            // INVALID_STATE 导致整个触摸初始化失败（2026-12-31
            // 真机点击无反应病因）。
            let _ = sys::gpio_install_isr_service(0);
            esp_idf_svc::hal::gpio::set_isr_service_flag_unchecked();
            if check(sys::gpio_isr_handler_add(
                board::LCD_TE,
                Some(te_isr),
                ptr::null_mut(),
            ))
            .is_err()
            {
                log::warn!("display: TE ISR install failed");
                return;
            }
        }
        let before = TE_EDGE_COUNT.load(Ordering::Relaxed);
        std::thread::sleep(std::time::Duration::from_millis(100));
        let edges = TE_EDGE_COUNT.load(Ordering::Relaxed) - before;
        self.te_active = edges >= 2;
        log::info!(
            "display: TE GPIO{} probe edges/100ms={edges} te_sync={}",
            board::LCD_TE,
            self.te_active
        );
    }

    /// 等下一个 TE 边沿（防撕裂），最坏等 20ms 超时放行。
    /// 只在整帧/大脏区推送前调用，小窗口撕裂不可见不值得等。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    #[allow(dead_code)] // 点按延迟优先已停用，保留备查
    fn wait_te(&self) {
        use core::sync::atomic::Ordering;
        if !self.te_active {
            return;
        }
        let before = TE_EDGE_COUNT.load(Ordering::Relaxed);
        for _ in 0..20 {
            if TE_EDGE_COUNT.load(Ordering::Relaxed) != before {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
    }

    /// ST77922 脏区窗口推送：与上一帧 diff（reader-core
    /// dirty，x 已 4 对齐），无变化不推、脏区 ≥60% 全屏
    /// 整帧条带、否则逐窗口 draw_bitmap。顶栏电量/横幅/
    /// 按键反馈这类小更新传输量降到整帧的百分之几。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    fn flush_dirty(&mut self) -> Result<()> {
        // prev 先 take 出来，避免与 &mut self 推送方法借用冲突；
        // 任何路径返回前都放回（出错时放回旧基线，下次重推）。
        let Some(mut prev) = self.prev_frame.take() else {
            // 首帧：整帧推送并建立 prev 基线。
            self.flush_strips()?;
            let mut prev = FrameBuffer::new()?;
            prev.as_mut_slice()
                .copy_from_slice(self.framebuffer.as_slice());
            self.prev_frame = Some(prev);
            return Ok(());
        };
        let tracker = reader_core::dirty::diff_rects(
            prev.as_slice(),
            self.framebuffer.as_slice(),
            board::LCD_WIDTH,
            board::LCD_HEIGHT,
        );
        self.last_dirty_area = tracker.total_area();
        let result = (|| -> Result<()> {
            if tracker.is_empty() {
                return Ok(());
            }
            if tracker.should_full_frame(board::LCD_WIDTH, board::LCD_HEIGHT) {
                // 不等 TE：60Hz TE 平均多等约 8ms、最坏 16.7ms，
                // 点按响应优先于防撕裂（GRAM 面板撕裂只是一帧
                // 横线，厂家 LVGL 示例同样不等 TE）。wait_te 保留
                // 备查，probe 结果仍打日志。
                self.flush_strips()?;
                // prev 只同步脏矩形，不整帧 PSRAM 拷贝
                // 307KB（diff 已保证脏区外两帧逐像素相同）。
                for rect in tracker.rects() {
                    sync_prev_rect(&mut prev, &self.framebuffer, rect);
                }
                return Ok(());
            }
            for rect in tracker.rects() {
                self.flush_rect(rect)?;
                sync_prev_rect(&mut prev, &self.framebuffer, rect);
            }
            Ok(())
        })();
        self.prev_frame = Some(prev);
        result
    }

    /// 整帧条带推送（新板整帧路径，与旧板同条带口径）。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    fn flush_strips(&mut self) -> Result<()> {
        // 帧缓冲已是大端存放：条带只 memcpy PSRAM→内部 DMA
        // scratch 后 draw_bitmap，双缓冲交替防覆盖 DMA 在读
        // 的缓冲（见 DmaScratch）。
        let width = board::LCD_WIDTH as i32;
        let height = board::LCD_HEIGHT as usize;
        let strip = STRIP_ROWS as usize;
        let w = board::LCD_WIDTH as usize;
        let mut y = 0usize;
        while y < height {
            let rows = strip.min(height - y);
            let idx = self.scratch_idx;
            self.scratch_idx = 1 - idx;
            let n = rows * w;
            self.scratch[idx].as_mut_slice()[..n]
                .copy_from_slice(&self.framebuffer.as_slice()[y * w..y * w + n]);
            let ptr = self.scratch[idx].ptr;
            unsafe {
                check(sys::esp_lcd_panel_draw_bitmap(
                    self.panel,
                    0,
                    y as i32,
                    width,
                    (y + rows) as i32,
                    ptr as *const core::ffi::c_void,
                ))?;
            }
            y += rows;
        }
        Ok(())
    }

    /// 窗口推送一个脏矩形（x 须已 4 对齐，dirty 模块保证）：
    /// 逐行打包进 scratch 再 draw_bitmap，条带行数与
    /// max_transfer_sz 匹配（窗口宽 × STRIP_ROWS 上限）。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    fn flush_rect(&mut self, rect: reader_core::dirty::Rect) -> Result<()> {
        let w = board::LCD_WIDTH as usize;
        let rect_w = rect.w as usize;
        if rect_w == 0 {
            return Ok(());
        }
        // 每块行数受 scratch 容量限（宽窗口行数少）。
        let cap_rows = (self.scratch[0].len / rect_w).max(1);
        let mut y = rect.y;
        while y < rect.y_end() {
            let rows = ((rect.y_end() - y) as usize).min(cap_rows);
            let idx = self.scratch_idx;
            self.scratch_idx = 1 - idx;
            {
                let dst = self.scratch[idx].as_mut_slice();
                for row in 0..rows {
                    let start = (y as usize + row) * w + rect.x as usize;
                    dst[row * rect_w..(row + 1) * rect_w]
                        .copy_from_slice(&self.framebuffer.as_slice()[start..start + rect_w]);
                }
            }
            let ptr = self.scratch[idx].ptr;
            unsafe {
                check(sys::esp_lcd_panel_draw_bitmap(
                    self.panel,
                    rect.x as i32,
                    y as i32,
                    rect.x_end() as i32,
                    y as i32 + rows as i32,
                    ptr as *const core::ffi::c_void,
                ))?;
            }
            y += rows as u16;
        }
        Ok(())
    }

    /// 显示休眠：ST77922 SLPIN(0x10)/SLPOUT(0x11) raw 命令
    /// （组件未实现 disp_sleep）。Sleep In 停 DC/DC+振荡+
    /// 面板驱动、GRAM 保持，唤醒不用重画；SLPOUT 后须等
    /// 120ms。电流降幅与 SLPIN 后触摸应答待实测，与
    /// light sleep 的配合时序实测后接 main（现未接线）。
    /// **禁止**用 DTSB(0x4F) Deep Standby（RESX=EN 同网）。
    #[allow(dead_code)]
    pub fn set_sleep(&mut self, sleep: bool) -> Result<()> {
        // 休眠唤醒后同 set_display_on：作废门控基线。
        self.redraw_gate.invalidate();
        #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
        unsafe {
            let cmd = if sleep { 0x10 } else { 0x11 };
            check(sys::esp_lcd_panel_io_tx_param(self.io, cmd, ptr::null(), 0))?;
            if !sleep {
                std::thread::sleep(std::time::Duration::from_millis(120));
            }
            log::info!("display: ST77922 sleep={sleep}");
            Ok(())
        }
        #[cfg(not(all(not(feature = "qemu"), feature = "board-jc4832")))]
        {
            let _ = sleep;
            Err(sys::EspError::from_infallible::<
                { sys::ESP_ERR_NOT_SUPPORTED },
            >())
        }
    }

    /// Partial mode 实验 API（PTLON 0x12 + Partial Area
    /// 0x30，NORON 0x13 退出）：只扫描 sr..er 行省电。
    /// datasheet 支持、本板无实机记录，未实测前不要在
    /// 正式路径启用（docs/st77922-port.md §5 清单 5）。
    #[allow(dead_code)]
    pub fn set_partial_mode(&mut self, rows: Option<(u16, u16)>) -> Result<()> {
        #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
        unsafe {
            match rows {
                Some((sr, er)) => {
                    let param = [(sr >> 8) as u8, sr as u8, (er >> 8) as u8, er as u8];
                    check(sys::esp_lcd_panel_io_tx_param(
                        self.io,
                        0x30,
                        param.as_ptr() as *const core::ffi::c_void,
                        param.len(),
                    ))?;
                    check(sys::esp_lcd_panel_io_tx_param(
                        self.io,
                        0x12,
                        ptr::null(),
                        0,
                    ))?;
                }
                None => {
                    check(sys::esp_lcd_panel_io_tx_param(
                        self.io,
                        0x13,
                        ptr::null(),
                        0,
                    ))?;
                }
            }
            Ok(())
        }
        #[cfg(not(all(not(feature = "qemu"), feature = "board-jc4832")))]
        {
            let _ = rows;
            Err(sys::EspError::from_infallible::<
                { sys::ESP_ERR_NOT_SUPPORTED },
            >())
        }
    }

    /// Idle mode 实验 API（IDMON 0x39 / IDMOFF 0x38）：
    /// 8 色低功耗显示。datasheet 支持、本板无实机记录，
    /// 色偏/电流实测后再定（docs/st77922-port.md §5 清单 6）。
    #[allow(dead_code)]
    pub fn set_idle_mode(&mut self, idle: bool) -> Result<()> {
        #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
        unsafe {
            let cmd = if idle { 0x39 } else { 0x38 };
            check(sys::esp_lcd_panel_io_tx_param(self.io, cmd, ptr::null(), 0))?;
            Ok(())
        }
        #[cfg(not(all(not(feature = "qemu"), feature = "board-jc4832")))]
        {
            let _ = idle;
            Err(sys::EspError::from_infallible::<
                { sys::ESP_ERR_NOT_SUPPORTED },
            >())
        }
    }

    /// 阅读页：本地章节正文（reader-core 分页后的当前页）。
    /// 顶栏书名·章节名，正文按 session 的版式（字号档位
    /// 决定每行字数/行数，几何与 reader_core::reading_layout
    /// 同源），底栏章/页进度；notice（已是最后一章/本地无
    /// 此章等）以横幅压在正文下部，一眼可见。颜色全走
    /// theme token，深色模式不漏浅色块。左右热区翻页、
    /// 中间热区进目录（main 分发，目录内可返回书架）。
    pub fn render_reading(
        &mut self,
        session: &reader_core::ReadingSession,
        degraded_tier: Option<reader_core::FontSize>,
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        // 顶栏放不下「书名 · 章节名」时只留章节名，
        // 不截出半截省略号（书名在书架/底栏章数可辨）。
        let combined = format!("{} · {}", session.book_title(), session.chapter_title());
        let title = if self.fonts.text_width(&combined, 13) <= 232 {
            combined
        } else {
            self.truncate(session.chapter_title(), 13, 232)
        };
        self.draw_top_bar(&title);
        let layout = session.layout();
        let px = layout.font_px as u8;
        let mut baseline = i32::from(layout.margin_y_px) + i32::from(layout.font_px);
        if let Some(page) = session.current_page() {
            for line in &page.lines {
                if !line.blank {
                    self.fonts.draw_text(
                        &mut self.framebuffer,
                        &line.text,
                        i32::from(layout.margin_x_px),
                        baseline,
                        px,
                        self.theme.ink565(),
                    );
                }
                baseline += i32::from(layout.line_height_px);
            }
        }
        // 底栏分隔线：正文末行基线上限与底栏基线同源于
        // reader-core（READING_LAST_BASELINE_MAX_PX /
        // READING_FOOTER_BASELINE_PX），中间留空带+分隔线，
        // 末行不被底栏压。notice 时横幅优先于正文下部。
        let footer_baseline = i32::from(reader_core::READING_FOOTER_BASELINE_PX);
        self.framebuffer.fill_rect(
            0,
            (footer_baseline - 14) as u16,
            board::LCD_WIDTH,
            1,
            self.theme.border565(),
        );
        let progress = format!(
            "第 {} / {} 章 · 本章第 {} / {} 页",
            session.chapter_index() + 1,
            session.local_chapters(),
            session.page_index() + 1,
            session.page_count()
        );
        self.fonts.draw_text(
            &mut self.framebuffer,
            &progress,
            12,
            footer_baseline,
            12,
            self.theme.muted565(),
        );
        // overlay 开时右下角让给 FPS/CPU，页脚提示不画防重叠。
        let hint = if self.perf_enabled {
            ""
        } else {
            "左右翻页 · 中间目录"
        };
        let hint_w = self.fonts.text_width(hint, 12);
        self.fonts.draw_text(
            &mut self.framebuffer,
            hint,
            i32::from(board::LCD_WIDTH) - 12 - hint_w,
            footer_baseline,
            12,
            self.theme.muted565(),
        );
        // 字号降级横幅：20/24 档缺 TF 字库时每页明示回退
        // 16px、档位保留。版式已少排 3 行给横幅留位
        // （reading_layout_for_tier），不遮正文；notice
        // （已是最后一章等）同位优先，降级提示让位一页。
        if session.notice().is_none() {
            if let Some(tier) = degraded_tier {
                let banner = reader_core::Rect::new(8, 404, board::LCD_WIDTH - 16, 44);
                self.framebuffer.fill_rounded_rect(
                    i32::from(banner.x),
                    i32::from(banner.y),
                    i32::from(banner.w),
                    i32::from(banner.h),
                    reader_core::theme::radius::CARD,
                    self.theme.banner_bg565(),
                );
                self.framebuffer.stroke_rounded_rect(
                    i32::from(banner.x),
                    i32::from(banner.y),
                    i32::from(banner.w),
                    i32::from(banner.h),
                    reader_core::theme::radius::CARD,
                    self.theme.accent565(),
                );
                self.draw_centered(
                    &format!("字号 {}px 需 TF 字库 {}", tier.px(), tier.tf_file_name()),
                    i32::from(banner.y) + 24,
                    14,
                    self.theme.banner_fg565(),
                );
                self.draw_centered(
                    "已回退 16px 显示 · 档位保留",
                    i32::from(banner.y) + 44,
                    14,
                    self.theme.banner_fg565(),
                );
            }
        }
        if let Some(notice) = session.notice() {
            let banner = reader_core::Rect::new(8, 404, board::LCD_WIDTH - 16, 44);
            self.framebuffer.fill_rounded_rect(
                i32::from(banner.x),
                i32::from(banner.y),
                i32::from(banner.w),
                i32::from(banner.h),
                reader_core::theme::radius::CARD,
                self.theme.banner_bg565(),
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(banner.x),
                i32::from(banner.y),
                i32::from(banner.w),
                i32::from(banner.h),
                reader_core::theme::radius::CARD,
                self.theme.accent565(),
            );
            let lines = self.wrap_text(notice, 14, i32::from(banner.w) - 24);
            let first_baseline = if lines.len() > 1 {
                i32::from(banner.y) + 20
            } else {
                i32::from(banner.y) + 28
            };
            for (i, line) in lines.iter().take(2).enumerate() {
                self.draw_centered(
                    line,
                    first_baseline + i as i32 * 18,
                    14,
                    self.theme.banner_fg565(),
                );
            }
        }
    }

    /// 阅读页空状态：尚未打开任何书（无书签/书签失效时
    /// 开机直达书架，这里只作兜底画面，不许白屏无提示）。
    pub fn render_reading_empty(&mut self) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("电子书");
        self.draw_centered("尚未打开书籍", 210, 20, self.theme.ink565());
        self.draw_centered("回书架点一本书开始阅读", 244, 14, self.theme.muted565());
        let font_text = if self.fonts.tf_tier_count() > 0 {
            format!("TF 字库 {} 档", self.fonts.tf_tier_count())
        } else {
            "内置兜底字库".to_string()
        };
        self.draw_centered(&font_text, 280, 12, self.theme.muted565());
    }

    /// 锁屏：已设 PIN 才出现（默认无 PIN 开机跳过本屏）。
    /// 无可靠 RTC，不画假时钟：大字「已锁定」+ PIN 圆点 +
    /// 数字键盘（几何在 ui::pin_keypad_keys，与命中共用）。
    /// `cooldown_remaining_secs` 有值时键盘置灰 + 倒计时，
    /// 点按由 main 喂 PinGate 后回 LockedOut、不会有反馈动作。
    /// `dot_offset` 是输错抖动时的圆点横移（main 驱动几帧）。
    pub fn render_lock(
        &mut self,
        entered: usize,
        error: Option<&str>,
        cooldown_remaining_secs: Option<u64>,
        dot_offset: i32,
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        let status = match cooldown_remaining_secs {
            Some(secs) => format!("输错次数过多，请在 {}:{:02} 后重试", secs / 60, secs % 60),
            None => error.unwrap_or_default().to_string(),
        };
        self.render_pin_entry(
            "已锁定",
            "输入四位数 PIN",
            entered,
            (!status.is_empty()).then_some(status.as_str()),
            cooldown_remaining_secs.is_some(),
            "清空",
            "输满四位自动解锁",
            dot_offset,
        );
    }

    /// PIN 设置/更改/关闭流程屏（设置子屏）：与锁屏同几何，
    /// 中间功能键是「取消」（放弃流程回设置），标题/提示随
    /// PinSetup 阶段由 main 给。
    pub fn render_pin_setup(&mut self, prompt: &str, entered: usize, error: Option<&str>) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.render_pin_entry(
            "锁屏 PIN",
            prompt,
            entered,
            error,
            false,
            "取消",
            "输满四位自动确认 · 只存 hash，不做真加密",
            0,
        );
    }

    /// 锁屏与 PIN 设置共用的 PIN 输入版式：标题、提示、圆点、
    /// 状态行（错误/冷却倒计时）、数字键盘、底部小字。
    #[allow(clippy::too_many_arguments)]
    fn render_pin_entry(
        &mut self,
        title: &str,
        prompt: &str,
        entered: usize,
        status: Option<&str>,
        keypad_disabled: bool,
        middle_label: &'static str,
        hint: &str,
        dot_offset: i32,
    ) {
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar(title);
        self.draw_centered(title, 84, 28, self.theme.ink565());
        self.draw_centered(prompt, 118, 16, self.theme.muted565());
        // PIN 圆点：已输入填实强调色，未输入空心环。
        let entered = entered.min(crate::ui::PIN_LEN);
        let first_cx = i32::from(board::LCD_WIDTH) / 2
            - (crate::ui::PIN_LEN as i32 - 1) * crate::ui::PIN_DOT_GAP / 2
            + dot_offset;
        for i in 0..crate::ui::PIN_LEN {
            let cx = first_cx + i as i32 * crate::ui::PIN_DOT_GAP;
            if i < entered {
                self.fill_circle(
                    cx,
                    crate::ui::PIN_DOTS_Y,
                    crate::ui::PIN_DOT_R,
                    self.theme.accent565(),
                );
            } else {
                self.fill_circle(
                    cx,
                    crate::ui::PIN_DOTS_Y,
                    crate::ui::PIN_DOT_R,
                    self.theme.border565(),
                );
                self.fill_circle(
                    cx,
                    crate::ui::PIN_DOTS_Y,
                    crate::ui::PIN_DOT_R - 2,
                    self.theme.bg565(),
                );
            }
        }
        if let Some(status) = status {
            let text = self.truncate(status, 15, 288);
            self.draw_centered(&text, 212, 15, self.theme.accent565());
        }
        for key in crate::ui::pin_keypad_keys(middle_label) {
            let (bg, fg) = if keypad_disabled {
                (self.theme.nav_bg565(), self.theme.muted565())
            } else {
                match key.key {
                    reader_core::Key::Digit(_) => (self.theme.surface565(), self.theme.ink565()),
                    _ => (self.theme.nav_bg565(), self.theme.ink565()),
                }
            };
            self.framebuffer.fill_rounded_rect(
                i32::from(key.rect.x),
                i32::from(key.rect.y),
                i32::from(key.rect.w),
                i32::from(key.rect.h),
                reader_core::theme::radius::KEY,
                bg,
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(key.rect.x),
                i32::from(key.rect.y),
                i32::from(key.rect.w),
                i32::from(key.rect.h),
                reader_core::theme::radius::KEY,
                self.theme.border565(),
            );
            let px: u8 = if matches!(key.key, reader_core::Key::Digit(_)) {
                20
            } else {
                16
            };
            let tw = self.fonts.text_width(key.label, px);
            self.fonts.draw_text(
                &mut self.framebuffer,
                key.label,
                i32::from(key.rect.x) + (i32::from(key.rect.w) - tw) / 2,
                i32::from(key.rect.y) + i32::from(key.rect.h) / 2 + 7,
                px,
                fg,
            );
        }
        self.draw_centered(hint, 462, 13, self.theme.muted565());
    }

    /// 主屏：2×2 应用方格（注册表与几何在 reader-core nav，
    /// 与 ui::home_app_at 命中共用 layout_app_grid）。无底栏，
    /// 网格本身就是导航。图标是色块 + 大字字形，无图片资产；
    /// 颜色全走 theme token（电子书强调色、占位格弱化）。
    pub fn render_home(&mut self) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("主屏");
        self.draw_centered("番茄阅读器", 64, 22, self.theme.ink565());
        let cells = reader_core::layout_app_grid(
            reader_core::nav::home_grid_area(),
            reader_core::nav::DEFAULT_GRID_GAP_PX,
        );
        for cell in cells {
            let app = reader_core::app_entry(cell.app);
            let rect = cell.rect;
            self.framebuffer.fill_rounded_rect(
                i32::from(rect.x),
                i32::from(rect.y),
                i32::from(rect.w),
                i32::from(rect.h),
                reader_core::theme::radius::TILE,
                self.theme.surface565(),
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(rect.x),
                i32::from(rect.y),
                i32::from(rect.w),
                i32::from(rect.h),
                reader_core::theme::radius::TILE,
                self.theme.border565(),
            );
            let (icon_bg, glyph, glyph_color) = if app.placeholder {
                // 占位磁贴置灰：一眼看出还不能用。
                let glyph = match app.icon {
                    reader_core::IconId::Tiles2048 => "2",
                    reader_core::IconId::Gamepad => "游",
                    _ => "具",
                };
                (self.theme.nav_bg565(), glyph, self.theme.muted565())
            } else {
                match app.icon {
                    reader_core::IconId::Book => {
                        (self.theme.accent565(), "书", self.theme.on_accent565())
                    }
                    reader_core::IconId::Tiles2048 => {
                        (self.theme.highlight565(), "2", self.theme.accent565())
                    }
                    reader_core::IconId::Gamepad => {
                        (self.theme.nav_bg565(), "游", self.theme.muted565())
                    }
                    reader_core::IconId::Toolbox => {
                        (self.theme.nav_bg565(), "具", self.theme.muted565())
                    }
                }
            };
            let icon = 56u16;
            let ix = rect.x + (rect.w - icon) / 2;
            let iy = rect.y + 18;
            self.framebuffer.fill_rounded_rect(
                i32::from(ix),
                i32::from(iy),
                i32::from(icon),
                i32::from(icon),
                reader_core::theme::radius::CARD,
                icon_bg,
            );
            let gw = self.fonts.text_width(glyph, 36);
            self.fonts.draw_text(
                &mut self.framebuffer,
                glyph,
                i32::from(ix) + (i32::from(icon) - gw) / 2,
                i32::from(iy) + 42,
                36,
                glyph_color,
            );
            let name_w = self.fonts.text_width(app.name, 20);
            self.fonts.draw_text(
                &mut self.framebuffer,
                app.name,
                i32::from(rect.x) + (i32::from(rect.w) - name_w) / 2,
                i32::from(rect.y) + 106,
                20,
                if app.placeholder {
                    self.theme.muted565()
                } else {
                    self.theme.ink565()
                },
            );
            let (sub, sub_color) = if app.placeholder {
                (crate::ui::PLACEHOLDER_TEXT, self.theme.muted565())
            } else {
                ("书架 · 阅读", self.theme.muted565())
            };
            let sub_w = self.fonts.text_width(sub, 14);
            self.fonts.draw_text(
                &mut self.framebuffer,
                sub,
                i32::from(rect.x) + (i32::from(rect.w) - sub_w) / 2,
                i32::from(rect.y) + 128,
                14,
                sub_color,
            );
        }
        self.draw_button(crate::ui::home_power_rect(), "电源 · 休眠 / 关机", false);
    }

    /// 阅读菜单 overlay：中区唤出，进度口径明示在顶部。
    pub fn render_reading_menu(&mut self, progress: &str, font_label: &str) {
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("阅读菜单");
        self.draw_centered(progress, 84, 15, self.theme.muted565());
        let labels = [
            "返回书架".to_string(),
            "目录".to_string(),
            format!("字号：{font_label}（点按切换）"),
            "设置".to_string(),
            "继续阅读".to_string(),
        ];
        for (index, label) in labels.iter().enumerate() {
            self.draw_button(
                crate::ui::reading_menu_button_rect(index),
                label,
                index == 4,
            );
        }
    }

    /// 危险操作二次确认（强制全下/关机/删书）。
    pub fn render_confirm(&mut self, title: &str, detail: &str, confirm_label: &str) {
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("确认");
        self.draw_centered(title, 130, 24, self.theme.ink565());
        self.draw_centered(detail, 170, 15, self.theme.muted565());
        self.draw_button(crate::ui::confirm_button_rect(0), confirm_label, true);
        self.draw_button(crate::ui::confirm_button_rect(1), "取消", false);
    }

    /// 按下高亮反馈：在按下点画 accent 圆环（抬起重绘清除）。
    pub fn draw_pressed(&mut self, x: u16, y: u16) {
        self.framebuffer.stroke_rounded_rect(
            i32::from(x) - 18,
            i32::from(y) - 18,
            36,
            36,
            18,
            self.theme.accent565(),
        );
    }

    /// 按下反馈快路径：备份圆环下像素、画圆环、只推
    /// 36x36 窗口。旧路径为圆环整屏 render+diff+flush，
    /// 软件渲染整屏是点按延迟大头；窗口传输仅约 2.6KB
    /// （40MHz QSPI 理论约 0.13ms）。prev_frame 同步该
    /// 窗口，否则 clear 时 diff 看不到变化、圆环留在屏上。
    pub fn show_pressed(&mut self, x: u16, y: u16) {
        self.clear_pressed();
        let rect =
            reader_core::dirty::Rect::new(x.saturating_sub(18), y.saturating_sub(18), 36, 36);
        let Some(rect) = rect.align_x4(board::LCD_WIDTH, board::LCD_HEIGHT) else {
            return;
        };
        let w = board::LCD_WIDTH as usize;
        let mut patch = Vec::with_capacity(rect.area() as usize);
        for row in rect.y..rect.y_end() {
            let start = row as usize * w + rect.x as usize;
            patch.extend_from_slice(&self.framebuffer.as_slice()[start..start + rect.w as usize]);
        }
        self.draw_pressed(x, y);
        self.pressed_patch = Some((rect, patch));
        self.flush_pressed_rect(rect);
    }

    /// 清除按下圆环：恢复备份像素并只推该窗口。无 patch
    /// （已被整帧渲染覆盖）时为空操作，圆环由整帧路径处理。
    pub fn clear_pressed(&mut self) {
        let Some((rect, patch)) = self.pressed_patch.take() else {
            return;
        };
        let w = board::LCD_WIDTH as usize;
        for (i, row) in (rect.y..rect.y_end()).enumerate() {
            let start = row as usize * w + rect.x as usize;
            let src = i * rect.w as usize;
            self.framebuffer.as_mut_slice()[start..start + rect.w as usize]
                .copy_from_slice(&patch[src..src + rect.w as usize]);
        }
        self.flush_pressed_rect(rect);
    }

    fn flush_pressed_rect(&mut self, rect: reader_core::dirty::Rect) {
        #[cfg(all(feature = "board-jc4832", not(feature = "qemu")))]
        {
            if let Err(e) = self.flush_rect(rect) {
                log::error!("pressed feedback flush failed: {e:?}");
                return;
            }
            if let Some(prev) = self.prev_frame.as_mut() {
                let w = board::LCD_WIDTH as usize;
                for row in rect.y..rect.y_end() {
                    let start = row as usize * w + rect.x as usize;
                    prev.as_mut_slice()[start..start + rect.w as usize].copy_from_slice(
                        &self.framebuffer.as_slice()[start..start + rect.w as usize],
                    );
                }
            }
        }
        #[cfg(not(all(feature = "board-jc4832", not(feature = "qemu"))))]
        {
            let _ = rect;
            // 旧板/QEMU 无真窗口：整帧推（patch 已由
            // flush_full_frame 作废，恢复逻辑不依赖它）。
            let patch = self.pressed_patch.take();
            let _ = self.flush_full_frame();
            self.pressed_patch = patch;
        }
    }

    /// 设置同步 overlay 开关（main 渲染/采样前调用）。
    pub fn set_perf_enabled(&mut self, enabled: bool) {
        self.perf_enabled = enabled;
    }

    /// 把 overlay pill 画进帧缓冲（整帧渲染时由 main 在
    /// flush 前调用，窗口采样更新时 perf_tick 内部调用）。
    pub fn draw_perf_overlay(&mut self) {
        if !self.perf_enabled {
            return;
        }
        let r = crate::ui::perf_overlay_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(r.x),
            i32::from(r.y),
            i32::from(r.w),
            i32::from(r.h),
            9,
            self.theme.surface565(),
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(r.x),
            i32::from(r.y),
            i32::from(r.w),
            i32::from(r.h),
            9,
            self.theme.border565(),
        );
        let text = format!(
            "{} FPS · CPU {}%",
            self.perf_sample.fps, self.perf_sample.cpu_percent
        );
        let tw = self.fonts.text_width(&text, 11);
        self.fonts.draw_text(
            &mut self.framebuffer,
            &text,
            i32::from(r.x) + (i32::from(r.w) - tw) / 2,
            i32::from(r.y) + 13,
            11,
            self.theme.muted565(),
        );
    }

    /// 主循环每圈喂忙/闲耗时；满 500ms 采样并只推
    /// overlay 小窗口（116x18，约 4KB），不整屏重绘、
    /// 不拖触摸。关时为空操作。
    pub fn perf_tick(&mut self, busy_us: u64, idle_us: u64) {
        if !self.perf_enabled {
            return;
        }
        let now_ms = self.perf_epoch.elapsed().as_millis() as u64;
        if let Some(sample) = self.perf.tick(now_ms, busy_us, idle_us) {
            self.perf_sample = sample;
            self.draw_perf_overlay();
            let r = crate::ui::perf_overlay_rect();
            self.flush_pressed_rect(reader_core::dirty::Rect::new(r.x, r.y, r.w, r.h));
        }
    }

    /// 统一返回键 overlay：顶栏左上固定位。
    pub fn draw_back_overlay(&mut self) {
        let r = crate::ui::back_button_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(r.x),
            i32::from(r.y),
            i32::from(r.w),
            i32::from(r.h),
            reader_core::theme::radius::BUTTON,
            self.theme.surface565(),
        );
        self.fonts.draw_text(
            &mut self.framebuffer,
            "< 返回",
            i32::from(r.x) + 10,
            i32::from(r.y) + 22,
            15,
            self.theme.ink565(),
        );
    }

    /// 电源菜单：熄屏休眠 / 关机 / 返回。板子无电源键，
    /// USB 供电拔线即断电，屏上明示。
    pub fn render_power(&mut self) {
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("电源");
        self.draw_centered("休眠还是关机？", 104, 24, self.theme.ink565());
        self.draw_centered(
            "熄屏休眠：关背光断 Wi-Fi，点屏幕唤醒",
            140,
            14,
            self.theme.muted565(),
        );
        self.draw_centered(
            "关机：深睡，按 RESET 或拔插 USB 开机",
            164,
            14,
            self.theme.muted565(),
        );
        for (index, label) in ["熄屏休眠", "关机", "返回主屏"].iter().enumerate() {
            self.draw_button(crate::ui::power_button_rect(index), label, index == 0);
        }
        self.draw_centered("USB 供电时拔线即断电", 448, 13, self.theme.muted565());
    }

    /// 占位应用页：「敬请期待」大字 + 返回主屏大按钮
    /// （几何 ui::placeholder_back_rect，与命中共用）。
    pub fn render_placeholder(&mut self, app: reader_core::AppId) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        let entry = reader_core::app_entry(app);
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar(entry.name);
        self.draw_centered(entry.name, 150, 30, self.theme.ink565());
        self.draw_centered(crate::ui::PLACEHOLDER_TEXT, 226, 36, self.theme.accent565());
        self.draw_centered(
            "这个应用还在路上，先去看书吧",
            268,
            15,
            self.theme.muted565(),
        );
        self.draw_button(crate::ui::placeholder_back_rect(), "返回主屏", true);
    }

    /// PIN 管理页（已设 PIN 时点设置行进入）：更改 / 关闭 /
    /// 返回设置，纵向大按钮（几何 ui::pin_manage_button_rect）。
    pub fn render_pin_manage(&mut self) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("锁屏 PIN");
        self.draw_centered("锁屏 PIN 已设置", 104, 24, self.theme.ink565());
        self.draw_centered(
            "更改或关闭都要先输入当前 PIN",
            136,
            14,
            self.theme.muted565(),
        );
        for (index, label) in ["更改 PIN", "关闭 PIN", "返回设置"].iter().enumerate() {
            self.draw_button(crate::ui::pin_manage_button_rect(index), label, index == 0);
        }
    }

    /// 设置页真文字版：八行（锁屏 PIN/深睡唤醒/阅读字号/
    /// 防烧屏熄屏/Wi-Fi/扫描时长/同步服务器/手动同步，行高 40px，几何
    /// 在 ui 模块、与命中共用）+ 底部三键（深色/充满重置电量/返回
    /// 书架）。字号行右侧三段按钮直选 16/20/24px，选中档
    /// accent 填充；20/24 缺 TF 字库时标题下小字明示回退
    /// 16px（档位保留）。值由 main 传入。token 硬编码、
    /// 无设置行（sync 模块）。
    #[allow(clippy::too_many_arguments)] // 设置行值由 main 逐项传入，避免 display 依赖 NVS 设置类型
    pub fn render_settings(
        &mut self,
        pin_label: &str,
        wake_label: &str,
        font_size: reader_core::FontSize,
        font_degraded: bool,
        screen_timeout: reader_core::ScreenTimeout,
        wifi_label: &str,
        scan_timeout_secs: u16,
        server: Option<&str>,
        sync_label: &str,
        dark_mode: bool,
        perf_overlay: bool,
        notice: Option<&str>,
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("设置");
        for (index, row) in crate::ui::SETTINGS_ROWS.iter().enumerate() {
            let (x, y, w, h) = crate::ui::settings_row_rect(index);
            self.framebuffer.fill_rounded_rect(
                i32::from(x),
                i32::from(y),
                i32::from(w),
                i32::from(h),
                reader_core::theme::radius::CARD,
                self.theme.surface565(),
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(x),
                i32::from(y),
                i32::from(w),
                i32::from(h),
                reader_core::theme::radius::CARD,
                self.theme.border565(),
            );
            if *row == crate::ui::SettingsRow::FontSize {
                self.render_font_size_row(x, y, font_size, font_degraded);
                continue;
            }
            let value = match row {
                crate::ui::SettingsRow::Pin => pin_label.to_string(),
                crate::ui::SettingsRow::WakeTarget => wake_label.to_string(),
                crate::ui::SettingsRow::Wifi => wifi_label.to_string(),
                crate::ui::SettingsRow::WifiScanTimeout => {
                    format!("{scan_timeout_secs} 秒（左减右增）")
                }
                crate::ui::SettingsRow::SyncServer => server.unwrap_or("未设置").to_string(),
                crate::ui::SettingsRow::ScreenTimeout => screen_timeout.label().to_string(),
                crate::ui::SettingsRow::Sync => sync_label.to_string(),
                crate::ui::SettingsRow::PerfOverlay => if perf_overlay {
                    "开（右下角显示）"
                } else {
                    "关"
                }
                .to_string(),
                crate::ui::SettingsRow::FontSize => unreachable!("handled above"),
            };
            // 标题/副标题共用左右 padding：右 padding 24px
            // （ui::SETTINGS_ROW_TEXT_PAD_RIGHT），长副标题
            // 截断后右缘离行框有明确空带，不贴边不溢出。
            let text_max_w = i32::from(w)
                - i32::from(crate::ui::SETTINGS_ROW_TEXT_PAD_LEFT)
                - i32::from(crate::ui::SETTINGS_ROW_TEXT_PAD_RIGHT);
            self.fonts.draw_text(
                &mut self.framebuffer,
                row.title(),
                i32::from(x) + i32::from(crate::ui::SETTINGS_ROW_TEXT_PAD_LEFT),
                i32::from(y) + 18,
                16,
                self.theme.ink565(),
            );
            // 循环行（点按切档）与跳转行（进子屏）视觉分开：
            // 跳转行右侧 ›，循环行右侧 ‹› 档位提示。
            let marker = match row {
                crate::ui::SettingsRow::Pin
                | crate::ui::SettingsRow::Wifi
                | crate::ui::SettingsRow::SyncServer
                | crate::ui::SettingsRow::Sync => ">",
                _ => "< >",
            };
            let mw = self.fonts.text_width(marker, 18);
            self.fonts.draw_text(
                &mut self.framebuffer,
                marker,
                i32::from(x) + i32::from(w) - 14 - mw,
                i32::from(y) + 27,
                18,
                self.theme.muted565(),
            );
            let value = self.truncate(&value, 13, text_max_w);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &value,
                i32::from(x) + i32::from(crate::ui::SETTINGS_ROW_TEXT_PAD_LEFT),
                i32::from(y) + 34,
                13,
                self.theme.muted565(),
            );
        }
        self.draw_button(
            crate::ui::settings_bottom_rect(0),
            if dark_mode {
                "深色：开"
            } else {
                "深色：关"
            },
            dark_mode,
        );
        // 电量估计校准入口：充满后点按重置为 100%（模型
        // 与误差口径见 reader-core battery）。按钮文案
        // 写清动作前提，防误触把估计清零。
        self.draw_button(crate::ui::settings_bottom_rect(1), "充满重置电量", false);
        self.draw_button(crate::ui::settings_bottom_rect(2), "返回书架", false);
        // 点按反馈横幅（Wi-Fi/服务器不可用等）：覆盖最后
        // 一行整行，banner_bg 底+banner_fg 字与失败横幅同口径，
        // 一眼可见；下一次设置点按由 main 先清掉。
        if let Some(notice) = notice {
            let banner = crate::ui::settings_notice_rect();
            self.framebuffer.fill_rounded_rect(
                i32::from(banner.x),
                i32::from(banner.y),
                i32::from(banner.w),
                i32::from(banner.h),
                reader_core::theme::radius::CARD,
                self.theme.banner_bg565(),
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(banner.x),
                i32::from(banner.y),
                i32::from(banner.w),
                i32::from(banner.h),
                reader_core::theme::radius::CARD,
                self.theme.accent565(),
            );
            let lines = self.wrap_text(notice, 14, i32::from(banner.w) - 28);
            let first_baseline = if lines.len() > 1 {
                i32::from(banner.y) + 20
            } else {
                i32::from(banner.y) + 28
            };
            for (i, line) in lines.iter().take(2).enumerate() {
                self.draw_centered(
                    line,
                    first_baseline + i as i32 * 18,
                    14,
                    self.theme.banner_fg565(),
                );
            }
        }
    }

    /// 字号行：标题 + 状态小字（左）与三段档位按钮（右，
    /// 52x40px，几何 ui::font_size_segment_rect 与命中共用）。
    fn render_font_size_row(
        &mut self,
        x: u16,
        y: u16,
        font_size: reader_core::FontSize,
        font_degraded: bool,
    ) {
        self.fonts.draw_text(
            &mut self.framebuffer,
            "阅读字号",
            i32::from(x) + 14,
            i32::from(y) + 18,
            16,
            self.theme.ink565(),
        );
        let status = if font_degraded {
            "需TF·回退16px"
        } else if font_size == reader_core::FontSize::Px16 {
            "点选档位"
        } else {
            "TF字库已加载"
        };
        self.fonts.draw_text(
            &mut self.framebuffer,
            status,
            i32::from(x) + 14,
            i32::from(y) + 34,
            11,
            if font_degraded {
                self.theme.accent565()
            } else {
                self.theme.muted565()
            },
        );
        for (index, tier) in reader_core::FontSize::ALL.iter().enumerate() {
            let rect = crate::ui::font_size_segment_rect(index);
            let selected = *tier == font_size;
            let (bg, fg) = if selected {
                (
                    self.theme.primary_container565(),
                    self.theme.on_primary_container565(),
                )
            } else {
                (self.theme.surface565(), self.theme.ink565())
            };
            self.framebuffer.fill_rounded_rect(
                i32::from(rect.x),
                i32::from(rect.y),
                i32::from(rect.w),
                i32::from(rect.h),
                reader_core::theme::radius::CARD,
                bg,
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(rect.x),
                i32::from(rect.y),
                i32::from(rect.w),
                i32::from(rect.h),
                reader_core::theme::radius::CARD,
                if selected {
                    self.theme.accent565()
                } else {
                    self.theme.border565()
                },
            );
            let label = format!("{}px", tier.px());
            let tw = self.fonts.text_width(&label, 15);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &label,
                i32::from(rect.x) + (i32::from(rect.w) - tw) / 2,
                i32::from(rect.y) + 29,
                16,
                fg,
            );
        }
    }

    /// Wi-Fi 屏真文字版：按 WifiFlow 状态画列表/键盘/状态子屏，
    /// 几何全部来自 reader-core，与 ui::wifi_tap_at 命中共用。
    pub fn render_wifi(&mut self, flow: &reader_core::WifiFlow) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        use reader_core::wifi::WifiState;
        match flow.state() {
            WifiState::Idle | WifiState::Scanning => self.render_wifi_list(flow),
            WifiState::EnteringPassword => {
                let label = format!("网络：{}", flow.selected_ssid().unwrap_or(""));
                if let Some(keyboard) = flow.keyboard() {
                    self.render_keyboard("Wi-Fi 密码", &label, "输入密码", keyboard, None);
                }
            }
            WifiState::Connecting | WifiState::Connected | WifiState::Failed => {
                self.render_wifi_status(flow)
            }
        }
    }

    fn render_wifi_list(&mut self, flow: &reader_core::WifiFlow) {
        use reader_core::wifi::{
            wifi_back_button_rect, wifi_row_rect, wifi_scan_button_rect, wifi_server_button_rect,
            WifiState, WIFI_VISIBLE_ROWS,
        };
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("Wi-Fi");
        let scan = wifi_scan_button_rect();
        let scanning = flow.state() == WifiState::Scanning;
        let label = if scanning {
            format!(
                "取消扫描（{} / {} 秒）",
                flow.scan_elapsed_ms() / 1000,
                flow.scan_timeout_secs()
            )
        } else if flow.networks().is_empty() {
            "扫描 Wi-Fi".to_string()
        } else {
            "重新扫描".to_string()
        };
        self.framebuffer.fill_rounded_rect(
            i32::from(scan.x),
            i32::from(scan.y),
            i32::from(scan.w),
            i32::from(scan.h),
            reader_core::theme::radius::BUTTON,
            if scanning {
                self.theme.highlight565()
            } else {
                self.theme.accent565()
            },
        );
        let label_color = if scanning {
            self.theme.accent565()
        } else {
            self.theme.on_accent565()
        };
        let notice = flow.notice().filter(|_| !scanning);
        let label_baseline = if notice.is_some() {
            i32::from(scan.y) + 18
        } else {
            i32::from(scan.y) + 27
        };
        self.draw_centered(&label, label_baseline, 17, label_color);
        if let Some(notice) = notice {
            let text = self.truncate(notice, 12, i32::from(scan.w) - 24);
            self.draw_centered(&text, i32::from(scan.y) + 34, 12, self.theme.on_accent565());
        }

        if flow.networks().is_empty() {
            let main = if scanning {
                "正在扫描…"
            } else {
                "尚未扫描"
            };
            self.draw_centered(main, 210, 18, self.theme.ink565());
            self.draw_centered("点上方按钮手动扫描一次", 242, 14, self.theme.muted565());
            self.draw_centered("不自动扫描，扫完关射频省电", 268, 14, self.theme.muted565());
        } else {
            for visible in 0..WIFI_VISIBLE_ROWS {
                let index = flow.scroll_offset() + visible;
                let Some(network) = flow.networks().get(index) else {
                    break;
                };
                let row = wifi_row_rect(visible);
                let connected = flow.is_connected(&network.ssid);
                if connected {
                    self.framebuffer.fill_rounded_rect(
                        8,
                        i32::from(row.y),
                        i32::from(board::LCD_WIDTH) - 16,
                        i32::from(row.h),
                        reader_core::theme::radius::CARD,
                        self.theme.highlight565(),
                    );
                }
                let baseline = i32::from(row.y) + 26;
                let ssid = self.truncate(&network.ssid, 16, 168);
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    &ssid,
                    14,
                    baseline,
                    16,
                    if scanning {
                        self.theme.muted565()
                    } else {
                        self.theme.ink565()
                    },
                );
                // 右侧：信号格 + 加密方式 + 已连接/已保存标签。
                let mut right = i32::from(board::LCD_WIDTH) - 14;
                self.draw_signal_bars(right, i32::from(row.y) + 20, network.signal_bars());
                right -= 38;
                let security = network.security.label();
                let sw = self.fonts.text_width(security, 12);
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    security,
                    right - sw,
                    baseline,
                    12,
                    self.theme.muted565(),
                );
                right -= sw + 8;
                let tag = if connected {
                    Some("已连接")
                } else if flow.is_saved(&network.ssid) {
                    Some("已保存")
                } else {
                    None
                };
                if let Some(tag) = tag {
                    let tw = self.fonts.text_width(tag, 12);
                    self.fonts.draw_text(
                        &mut self.framebuffer,
                        tag,
                        right - tw,
                        baseline,
                        12,
                        self.theme.accent565(),
                    );
                }
                self.framebuffer.fill_rect(
                    0,
                    row.bottom() - 1,
                    board::LCD_WIDTH,
                    1,
                    self.theme.border565(),
                );
            }
        }

        self.draw_button(wifi_back_button_rect(), "返回", false);
        self.draw_button(wifi_server_button_rect(), "服务器地址", false);
        let total = flow.networks().len();
        let radio = if flow.radio_on() { "开" } else { "关" };
        let hint = if total > WIFI_VISIBLE_ROWS {
            format!("共 {total} 个网络 · 可滚动 · 射频{radio}")
        } else if total > 0 {
            format!("点选网络连接 · 射频{radio}")
        } else {
            format!("射频{radio} · 单次扫描上限 {} 秒", flow.scan_timeout_secs())
        };
        self.draw_centered(&hint, 428, 12, self.theme.muted565());
    }

    fn render_wifi_status(&mut self, flow: &reader_core::WifiFlow) {
        use reader_core::wifi::{wifi_status_button_rect, WifiState};
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("Wi-Fi");
        let (headline, detail, buttons): (&str, String, &[(&str, bool)]) = match flow.state() {
            WifiState::Connecting => (
                "连接中…",
                "正在连接，请稍候".to_string(),
                &[("取消连接", false)],
            ),
            WifiState::Connected => (
                "已连接",
                "密码已保存，下次点选确认即可".to_string(),
                &[
                    ("同步服务器", true),
                    ("断开连接", false),
                    ("返回列表", false),
                ],
            ),
            WifiState::Failed => (
                "连接失败",
                flow.fail_reason()
                    .map(|reason| reason.message().to_string())
                    .unwrap_or_else(|| "请重试".to_string()),
                &[("重试连接", true), ("修改密码", false), ("返回列表", false)],
            ),
            _ => return,
        };
        let headline_color = if flow.state() == WifiState::Failed {
            self.theme.accent565()
        } else {
            self.theme.ink565()
        };
        self.draw_centered(headline, 128, 30, headline_color);
        if let Some(ssid) = flow.connected_ssid().or_else(|| flow.selected_ssid()) {
            let ssid = self.truncate(ssid, 18, 288);
            self.draw_centered(&ssid, 168, 18, self.theme.ink565());
        }
        let detail = self.truncate(&detail, 14, 288);
        self.draw_centered(&detail, 200, 14, self.theme.muted565());
        let radio = if flow.radio_on() { "开" } else { "关" };
        self.draw_centered(&format!("射频{radio}"), 228, 12, self.theme.muted565());
        for (index, (label, primary)) in buttons.iter().enumerate() {
            self.draw_button(wifi_status_button_rect(index), label, *primary);
        }
    }

    /// 英文键盘屏真文字版（Wi-Fi 密码/同步服务器共用）：标题/标签
    /// + 输入框（掩码+显示切换）+ 提示/错误行 + reader-core 键盘。
    pub fn render_keyboard(
        &mut self,
        title: &str,
        label: &str,
        placeholder: &str,
        input: &reader_core::TextInput,
        error: Option<&str>,
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        use reader_core::keyboard::{
            input_box_rect, input_error_rect, input_hint_rect, input_label_rect, keyboard_area,
            reveal_button_rect, KeyKind, KeyboardPage, ShiftState,
        };
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar(title);
        let label_rect = input_label_rect();
        let label = self.truncate(label, 15, i32::from(label_rect.w));
        self.fonts.draw_text(
            &mut self.framebuffer,
            &label,
            i32::from(label_rect.x),
            i32::from(label_rect.y) + 17,
            15,
            self.theme.ink565(),
        );

        let box_rect = input_box_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(box_rect.x),
            i32::from(box_rect.y),
            i32::from(box_rect.w),
            i32::from(box_rect.h),
            reader_core::theme::radius::CARD,
            self.theme.surface565(),
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(box_rect.x),
            i32::from(box_rect.y),
            i32::from(box_rect.w),
            i32::from(box_rect.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        let text_max_w = if input.masked() {
            i32::from(reveal_button_rect().x - box_rect.x) - 28
        } else {
            i32::from(box_rect.w) - 28
        };
        let baseline = i32::from(box_rect.y) + 34;
        if input.is_empty() {
            self.fonts.draw_text(
                &mut self.framebuffer,
                placeholder,
                i32::from(box_rect.x) + 14,
                baseline,
                16,
                self.theme.muted565(),
            );
        } else {
            let shown = self.tail_text(&input.display_text(), 19, text_max_w);
            let end_x = self.fonts.draw_text(
                &mut self.framebuffer,
                &shown,
                i32::from(box_rect.x) + 14,
                baseline,
                19,
                self.theme.ink565(),
            );
            if end_x < i32::from(box_rect.x) + text_max_w + 14 {
                self.framebuffer.fill_rect(
                    (end_x + 2) as u16,
                    box_rect.y + 14,
                    2,
                    28,
                    self.theme.accent565(),
                );
            }
        }
        if input.masked() {
            let reveal = reveal_button_rect();
            self.framebuffer.fill_rounded_rect(
                i32::from(reveal.x),
                i32::from(reveal.y),
                i32::from(reveal.w),
                i32::from(reveal.h),
                reader_core::theme::radius::BUTTON,
                self.theme.nav_bg565(),
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(reveal.x),
                i32::from(reveal.y),
                i32::from(reveal.w),
                i32::from(reveal.h),
                reader_core::theme::radius::BUTTON,
                self.theme.border565(),
            );
            let text = if input.reveal() { "隐藏" } else { "显示" };
            let tw = self.fonts.text_width(text, 15);
            self.fonts.draw_text(
                &mut self.framebuffer,
                text,
                i32::from(reveal.x) + (i32::from(reveal.w) - tw) / 2,
                i32::from(reveal.y) + 26,
                15,
                self.theme.ink565(),
            );
        }

        let hint_rect = input_hint_rect();
        let hint = match (input.page(), input.shift()) {
            (KeyboardPage::Letters, ShiftState::Locked) => "大写锁定中 · 再点 Shift 取消",
            (KeyboardPage::Letters, ShiftState::Once) => "下一个字母大写 · 连点 Shift 锁定",
            (KeyboardPage::Letters, ShiftState::Off) => "Shift 点一次大写，连点两次锁定",
            (KeyboardPage::Symbols, _) => "常用符号 · 「更多」页有其余符号",
            (KeyboardPage::MoreSymbols, _) => "更多符号 · 快捷串整串插入",
        };
        self.fonts.draw_text(
            &mut self.framebuffer,
            hint,
            i32::from(hint_rect.x),
            i32::from(hint_rect.y) + 16,
            13,
            self.theme.muted565(),
        );
        let count = format!("{} / {}", input.len_chars(), input.config().max_chars);
        let cw = self.fonts.text_width(&count, 12);
        self.fonts.draw_text(
            &mut self.framebuffer,
            &count,
            i32::from(hint_rect.right()) - cw,
            i32::from(hint_rect.y) + 16,
            12,
            self.theme.muted565(),
        );
        if let Some(error) = error {
            let error_rect = input_error_rect();
            let text = self.truncate(error, 14, i32::from(error_rect.w));
            self.fonts.draw_text(
                &mut self.framebuffer,
                &text,
                i32::from(error_rect.x),
                i32::from(error_rect.y) + 16,
                14,
                self.theme.accent565(),
            );
        }

        for key in input.layout(keyboard_area()) {
            let (bg, fg, border) = match key.kind {
                KeyKind::Normal => (
                    self.theme.surface565(),
                    self.theme.ink565(),
                    self.theme.border565(),
                ),
                KeyKind::Function => (
                    self.theme.nav_bg565(),
                    self.theme.ink565(),
                    self.theme.border565(),
                ),
                KeyKind::ActiveFunction => (
                    self.theme.highlight565(),
                    self.theme.accent565(),
                    self.theme.accent565(),
                ),
                KeyKind::Confirm => (
                    self.theme.accent565(),
                    self.theme.on_accent565(),
                    self.theme.accent565(),
                ),
            };
            self.framebuffer.fill_rounded_rect(
                i32::from(key.rect.x),
                i32::from(key.rect.y),
                i32::from(key.rect.w),
                i32::from(key.rect.h),
                reader_core::theme::radius::KB_KEY,
                bg,
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(key.rect.x),
                i32::from(key.rect.y),
                i32::from(key.rect.w),
                i32::from(key.rect.h),
                reader_core::theme::radius::KB_KEY,
                border,
            );
            let label_chars = key.label.chars().count();
            let px: u8 = match label_chars {
                1 => 20,
                2 => 16,
                3..=4 => 14,
                _ => 12,
            };
            let tw = self.fonts.text_width(&key.label, px);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &key.label,
                i32::from(key.rect.x) + (i32::from(key.rect.w) - tw) / 2,
                i32::from(key.rect.y) + i32::from(key.rect.h) / 2 + i32::from(px) * 36 / 100,
                px,
                fg,
            );
            if key.label == "Shift" {
                match input.shift() {
                    ShiftState::Once => self.framebuffer.fill_rect(
                        key.rect.right() - 10,
                        key.rect.y + 4,
                        6,
                        6,
                        self.theme.accent565(),
                    ),
                    ShiftState::Locked => self.framebuffer.fill_rect(
                        key.rect.x + 6,
                        key.rect.bottom() - 6,
                        key.rect.w - 12,
                        3,
                        self.theme.accent565(),
                    ),
                    ShiftState::Off => {}
                }
            }
        }
    }

    /// 同步屏真文字版：状态大横幅（标题大字 + 说明小字，
    /// 颜色随状态）+ 三个纵向大按钮（开始同步/服务器
    /// 地址/返回，token 硬编码无按钮），矩形复用
    /// sync-client 公式、与 ui::sync_tap_at 命中共用。
    /// 进屏不联网，点「开始同步」才联网（main 分发）。
    /// `notice` 是本地拦截原因（未连 Wi-Fi/未设服务器/
    /// Wi-Fi 服务不可用）：有值时横幅直接显示原因，
    /// 不许只进串口日志让点按看起来没反应。
    pub fn render_sync(&mut self, state: &sync_client::SyncState, notice: Option<&str>) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        use sync_client::SyncState;
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("手动同步");
        let banner = sync_client::sync_status_banner_rect();
        let (bg, fg) = if notice.is_some() {
            (self.theme.banner_bg565(), self.theme.banner_fg565())
        } else {
            match state {
                SyncState::Idle => (self.theme.surface565(), self.theme.ink565()),
                SyncState::Running { .. } | SyncState::Done(_) => {
                    (self.theme.accent565(), self.theme.on_accent565())
                }
                SyncState::Failed { .. } => (self.theme.banner_bg565(), self.theme.banner_fg565()),
            }
        };
        self.framebuffer.fill_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            bg,
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        let (headline, detail) = match notice {
            Some(reason) => ("同步未开始", reason.to_string()),
            None => match state {
                SyncState::Idle => ("未同步", "点「开始同步」联网同步书架与进度".to_string()),
                SyncState::Running { stage } => ("同步中…", format!("正在{}", stage.label())),
                SyncState::Done(summary) => (
                    "同步完成",
                    format!(
                        "书架 {} 本 · 采用服务端进度 {} 本 · 保留本地 {} 本",
                        summary.shelf.len(),
                        summary.adopted.len(),
                        summary.kept_local
                    ),
                ),
                SyncState::Failed { stage, message } => {
                    ("同步失败", format!("{}：{}", stage.label(), message))
                }
            },
        };
        self.draw_centered(headline, i32::from(banner.y) + 34, 22, fg);
        // 详情折两行画全（失败原因不截断丢尾巴）；超过
        // 两行时第二行带省略号明示未显示全，不静默吞。
        let lines = self.wrap_text(&detail, 13, i32::from(banner.w) - 28);
        let first_baseline = if lines.len() > 1 {
            i32::from(banner.y) + 54
        } else {
            i32::from(banner.y) + 62
        };
        for (i, line) in lines.iter().take(2).enumerate() {
            let line = if i == 1 && lines.len() > 2 {
                self.truncate(&lines[1..].join(""), 13, i32::from(banner.w) - 28)
            } else {
                line.clone()
            };
            self.draw_centered(&line, first_baseline + i as i32 * 18, 13, fg);
        }
        let labels = ["开始同步", "服务器地址", "USB 传书", "返回"];
        for (index, label) in labels.iter().enumerate() {
            self.draw_button(sync_client::sync_button_rect(index), label, index == 0);
        }
        self.draw_centered(
            "不自动联网 · 失败不自动重试",
            396,
            12,
            self.theme.muted565(),
        );
    }

    /// USB 传书屏：状态文案 + 开始接收/返回（接收中由
    /// main 以进度文案重绘本屏，取消键在底部）。
    pub fn render_upload(&mut self, status: &str, receiving: bool) {
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("USB 传书");
        self.draw_centered("用 USB 线连电脑传书", 104, 22, self.theme.ink565());
        self.draw_centered(
            "电脑运行 tools/usb-upload.py 发 .txt",
            138,
            14,
            self.theme.muted565(),
        );
        let lines = self.wrap_text(status, 15, 280);
        for (i, line) in lines.iter().take(3).enumerate() {
            self.draw_centered(line, 190 + i as i32 * 24, 15, self.theme.accent565());
        }
        if receiving {
            self.draw_button(crate::ui::cancel_button_rect(), "取消传书", false);
        } else {
            self.draw_button(crate::ui::upload_button_rect(0), "开始接收", true);
            self.draw_button(crate::ui::upload_button_rect(1), "返回", false);
        }
    }

    /// 书架屏：本地书/在线书分区切换（默认本地，进书架已
    /// 自动扫 TF 卡 .txt）+ 本分区必要按钮 + 书列表 + 翻页。
    /// 几何在 ui 模块与命中共用。
    pub fn render_shelf(
        &mut self,
        books: &[reader_core::shelf::LocalBook],
        tab: crate::ui::ShelfTab,
        page: usize,
        notice: Option<&str>,
    ) {
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("书架");
        for (index, label) in ["本地书", "在线书"].iter().enumerate() {
            let selected = (index == 0) == (tab == crate::ui::ShelfTab::Local);
            self.draw_button(crate::ui::shelf_tab_rect(index), label, selected);
        }
        let actions: &[&str] = match tab {
            crate::ui::ShelfTab::Local => &["重新扫描 TF 卡", "设置"],
            crate::ui::ShelfTab::Online => &["搜索新书", "更新章节", "设置"],
        };
        for (index, label) in actions.iter().enumerate() {
            self.draw_button(crate::ui::shelf_action_rect(tab, index), label, false);
        }
        let visible: Vec<&reader_core::shelf::LocalBook> = books
            .iter()
            .filter(|b| tab.matches(b.is_local_import()))
            .collect();
        let pages = visible.len().div_ceil(crate::ui::LIBRARY_PAGE_ROWS).max(1);
        let page = page.min(pages - 1);
        let hint = match notice {
            Some(text) => text.to_string(),
            None => match tab {
                crate::ui::ShelfTab::Local => {
                    format!(
                        "TF 卡本地书 {} 本 · 第 {}/{} 页",
                        visible.len(),
                        page + 1,
                        pages
                    )
                }
                crate::ui::ShelfTab::Online => {
                    format!("在线书 {} 本 · 第 {}/{} 页", visible.len(), page + 1, pages)
                }
            },
        };
        let hint = self.truncate(&hint, 13, 288);
        self.draw_centered(&hint, 162, 14, self.theme.muted565());
        if visible.is_empty() {
            match tab {
                crate::ui::ShelfTab::Local => {
                    self.draw_centered("TF 卡里还没有小说", 252, 22, self.theme.ink565());
                    self.draw_centered("把 .txt 放 TF 卡根目录", 288, 15, self.theme.muted565());
                    self.draw_centered(
                        "点「重新扫描 TF 卡」就会出现在这里",
                        314,
                        13,
                        self.theme.muted565(),
                    );
                }
                crate::ui::ShelfTab::Online => {
                    self.draw_centered("还没有在线书", 252, 22, self.theme.ink565());
                    self.draw_centered("点「搜索新书」找书加入", 288, 15, self.theme.muted565());
                    self.draw_centered("下载的章节在这里看", 314, 13, self.theme.muted565());
                }
            }
        }
        for slot in 0..crate::ui::LIBRARY_PAGE_ROWS {
            let Some(book) = visible.get(page * crate::ui::LIBRARY_PAGE_ROWS + slot) else {
                break;
            };
            let row = crate::ui::library_row_rect(slot);
            self.framebuffer.fill_rounded_rect(
                i32::from(row.x),
                i32::from(row.y),
                i32::from(row.w),
                i32::from(row.h),
                reader_core::theme::radius::CARD,
                self.theme.surface565(),
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(row.x),
                i32::from(row.y),
                i32::from(row.w),
                i32::from(row.h),
                reader_core::theme::radius::CARD,
                self.theme.border565(),
            );
            let title = book.display_title();
            let title = self.truncate(&title, 18, i32::from(row.w) - 32);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &title,
                i32::from(row.x) + 14,
                i32::from(row.y) + 26,
                18,
                self.theme.ink565(),
            );
            let detail = if book.is_local_import() {
                format!("TF 卡本地书 · {} 章", book.local_latest_chapter)
            } else {
                let remote = book
                    .remote_latest_chapter
                    .map(|n| n.to_string())
                    .unwrap_or_else(|| "--".to_string());
                format!(
                    "{} · 已下载 {} / 共 {} 章",
                    book.author.as_deref().unwrap_or("作者待补"),
                    book.local_latest_chapter,
                    remote
                )
            };
            let detail = self.truncate(&detail, 14, i32::from(row.w) - 32);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &detail,
                i32::from(row.x) + 14,
                i32::from(row.y) + 47,
                14,
                self.theme.muted565(),
            );
        }
        self.draw_button(crate::ui::library_page_button_rect(0), "上一页", false);
        self.draw_button(crate::ui::library_page_button_rect(1), "下一页", false);
    }

    /// 目录屏（列表态/跳章态，几何在 ui 模块与命中共用）：
    /// 只列本地已下载章节，当前章高亮，点行直接跳；
    /// 跳章态是 reader-core 标准电话键盘（取消 0 退格末行、
    /// 0 居中）+ 整宽确认栏，越界/空输入的错误文案由
    /// main 给（notice），输入缓冲保留可退格修改。
    /// 颜色全走 theme token，深色模式不漏浅色块。
    #[allow(clippy::too_many_arguments)]
    pub fn render_directory(
        &mut self,
        session: &reader_core::ReadingSession,
        mode: crate::ui::DirectoryMode,
        page: usize,
        rows: &[crate::ui::DirectoryRow],
        input_text: &str,
        notice: Option<&str>,
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        let title = format!("目录 · {}", session.book_title());
        let title = self.truncate(&title, 13, 232);
        self.draw_top_bar(&title);
        let local = session.local_chapters();
        let remote = session
            .remote_chapters()
            .map(|n| n.to_string())
            .unwrap_or_else(|| "--".to_string());
        match mode {
            crate::ui::DirectoryMode::List => {
                for (index, label) in ["跳章输入", "返回阅读", "返回书架"].iter().enumerate()
                {
                    self.draw_button(crate::ui::directory_action_rect(index), label, index == 0);
                }
                let pages = (local as usize)
                    .div_ceil(crate::ui::DIRECTORY_PAGE_ROWS)
                    .max(1);
                let hint = match notice {
                    Some(text) => text.to_string(),
                    None => format!(
                        "本地 {} 章 / 远端 {} 章 · 当前第 {} 章 · 第 {}/{} 页",
                        local,
                        remote,
                        session.chapter_index() + 1,
                        page + 1,
                        pages
                    ),
                };
                let hint = self.truncate(&hint, 13, 288);
                let hint_color = if notice.is_some() {
                    self.theme.accent565()
                } else {
                    self.theme.muted565()
                };
                self.draw_centered(&hint, 86, 13, hint_color);
                if rows.is_empty() {
                    self.draw_centered("本地无章节", 220, 20, self.theme.ink565());
                    self.draw_centered("先回书架同步更新下载", 254, 14, self.theme.muted565());
                }
                for (visible, row) in rows.iter().enumerate() {
                    let rect = crate::ui::directory_row_rect(visible);
                    let current = row.chapter_index == session.chapter_index();
                    self.framebuffer.fill_rounded_rect(
                        i32::from(rect.x),
                        i32::from(rect.y),
                        i32::from(rect.w),
                        i32::from(rect.h),
                        reader_core::theme::radius::CARD,
                        if current {
                            self.theme.highlight565()
                        } else {
                            self.theme.surface565()
                        },
                    );
                    self.framebuffer.stroke_rounded_rect(
                        i32::from(rect.x),
                        i32::from(rect.y),
                        i32::from(rect.w),
                        i32::from(rect.h),
                        reader_core::theme::radius::CARD,
                        if current {
                            self.theme.accent565()
                        } else {
                            self.theme.border565()
                        },
                    );
                    // 行标题已含章号（main 组装：标题自带
                    // 「第N章」不重复加、没有才补），这里整行画。
                    let title_max = i32::from(rect.w) - 28 - if current { 52 } else { 0 };
                    let title = self.truncate(&row.title, 16, title_max);
                    self.fonts.draw_text(
                        &mut self.framebuffer,
                        &title,
                        i32::from(rect.x) + 14,
                        i32::from(rect.y) + 31,
                        17,
                        self.theme.ink565(),
                    );
                    if current {
                        let tag = "当前";
                        let tag_w = self.fonts.text_width(tag, 12) + 16;
                        let tag_x = i32::from(rect.right()) - 10 - tag_w;
                        self.framebuffer.fill_rounded_rect(
                            tag_x,
                            i32::from(rect.y) + 14,
                            tag_w,
                            18,
                            reader_core::theme::radius::CHIP,
                            self.theme.accent565(),
                        );
                        self.fonts.draw_text(
                            &mut self.framebuffer,
                            tag,
                            tag_x + 8,
                            i32::from(rect.y) + 27,
                            12,
                            self.theme.on_accent565(),
                        );
                    }
                }
                self.draw_button(crate::ui::directory_page_button_rect(0), "上一页", false);
                self.draw_button(crate::ui::directory_page_button_rect(1), "下一页", false);
            }
            crate::ui::DirectoryMode::Jump => {
                let input = crate::ui::directory_input_rect();
                self.framebuffer.fill_rounded_rect(
                    i32::from(input.x),
                    i32::from(input.y),
                    i32::from(input.w),
                    i32::from(input.h),
                    reader_core::theme::radius::CARD,
                    self.theme.surface565(),
                );
                self.framebuffer.stroke_rounded_rect(
                    i32::from(input.x),
                    i32::from(input.y),
                    i32::from(input.w),
                    i32::from(input.h),
                    reader_core::theme::radius::CARD,
                    self.theme.border565(),
                );
                let baseline = i32::from(input.y) + 31;
                let mut pen = self.fonts.draw_text(
                    &mut self.framebuffer,
                    "跳到第 ",
                    i32::from(input.x) + 14,
                    baseline,
                    16,
                    self.theme.ink565(),
                );
                if input_text.is_empty() {
                    pen = self.fonts.draw_text(
                        &mut self.framebuffer,
                        "章号",
                        pen,
                        baseline,
                        16,
                        self.theme.muted565(),
                    );
                } else {
                    pen = self.fonts.draw_text(
                        &mut self.framebuffer,
                        input_text,
                        pen,
                        baseline + 3,
                        24,
                        self.theme.accent565(),
                    );
                }
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    " 章",
                    pen,
                    baseline,
                    16,
                    self.theme.ink565(),
                );
                let total = format!("本地共 {local} 章");
                let total_w = self.fonts.text_width(&total, 13);
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    &total,
                    i32::from(input.right()) - 14 - total_w,
                    baseline,
                    13,
                    self.theme.muted565(),
                );
                let hint = match notice {
                    Some(text) => text.to_string(),
                    None => format!(
                        "当前第 {} 章 · 远端 {} 章 · 未下载章不能跳",
                        session.chapter_index() + 1,
                        remote
                    ),
                };
                let hint = self.truncate(&hint, 13, 288);
                let hint_color = if notice.is_some() {
                    self.theme.accent565()
                } else {
                    self.theme.muted565()
                };
                self.draw_centered(&hint, 108, 14, hint_color);
                let layout = reader_core::layout_keypad(crate::ui::directory_keypad_area(), 8);
                for key_rect in layout.iter() {
                    let (label, primary) = match key_rect.key {
                        reader_core::Key::Digit(d) => (d.to_string(), false),
                        reader_core::Key::Cancel => ("取消".to_string(), false),
                        reader_core::Key::Backspace => ("退格".to_string(), false),
                        reader_core::Key::Confirm => ("确认跳章".to_string(), true),
                    };
                    let rect = key_rect.rect;
                    let (bg, fg) = if primary {
                        (self.theme.accent565(), self.theme.on_accent565())
                    } else if matches!(key_rect.key, reader_core::Key::Digit(_)) {
                        (self.theme.surface565(), self.theme.ink565())
                    } else {
                        (self.theme.nav_bg565(), self.theme.ink565())
                    };
                    self.framebuffer.fill_rounded_rect(
                        i32::from(rect.x),
                        i32::from(rect.y),
                        i32::from(rect.w),
                        i32::from(rect.h),
                        reader_core::theme::radius::CARD,
                        bg,
                    );
                    self.framebuffer.stroke_rounded_rect(
                        i32::from(rect.x),
                        i32::from(rect.y),
                        i32::from(rect.w),
                        i32::from(rect.h),
                        reader_core::theme::radius::CARD,
                        if primary {
                            self.theme.accent565()
                        } else {
                            self.theme.border565()
                        },
                    );
                    let px: u8 = if matches!(key_rect.key, reader_core::Key::Digit(_)) {
                        20
                    } else {
                        16
                    };
                    let tw = self.fonts.text_width(&label, px);
                    self.fonts.draw_text(
                        &mut self.framebuffer,
                        &label,
                        i32::from(rect.x) + (i32::from(rect.w) - tw) / 2,
                        i32::from(rect.y) + i32::from(rect.h) / 2 + 8,
                        px,
                        fg,
                    );
                }
            }
        }
    }

    /// 搜索结果屏：返回书架 + 提示行 + 结果列表
    /// （书名/作者/总字数/总章节，缺字段 --，行高 44px）
    /// + 翻页行。点行 = 一键加入本地书架。
    pub fn render_search_results(
        &mut self,
        query: &str,
        hits: &[sync_client::SearchHit],
        page: usize,
        notice: Option<&str>,
        shelf: &[reader_core::shelf::LocalBook],
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("搜索结果");
        self.draw_button(crate::ui::results_back_rect(), "返回书架", false);
        let pages = hits.len().div_ceil(crate::ui::LIBRARY_PAGE_ROWS).max(1);
        let page = page.min(pages - 1);
        let hint = match notice {
            Some(text) => text.to_string(),
            None => format!(
                "「{}」共 {} 本 · 点行加入书架 · 第 {}/{} 页",
                query,
                hits.len(),
                page + 1,
                pages
            ),
        };
        let hint = self.truncate(&hint, 13, 288);
        self.draw_centered(&hint, 112, 14, self.theme.muted565());
        if hits.is_empty() {
            self.draw_centered("没有找到小说", 220, 20, self.theme.ink565());
            self.draw_centered(
                "换个关键词再搜（拼音/英文/片段）",
                254,
                14,
                self.theme.muted565(),
            );
        }
        for visible in 0..crate::ui::LIBRARY_PAGE_ROWS {
            let Some(hit) = hits.get(page * crate::ui::LIBRARY_PAGE_ROWS + visible) else {
                break;
            };
            let row = crate::ui::library_row_rect(visible);
            let in_shelf = shelf.iter().any(|b| b.book_id == hit.book_id);
            self.framebuffer.fill_rounded_rect(
                i32::from(row.x),
                i32::from(row.y),
                i32::from(row.w),
                i32::from(row.h),
                reader_core::theme::radius::CARD,
                if in_shelf {
                    self.theme.highlight565()
                } else {
                    self.theme.surface565()
                },
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(row.x),
                i32::from(row.y),
                i32::from(row.w),
                i32::from(row.h),
                reader_core::theme::radius::CARD,
                self.theme.border565(),
            );
            let title = hit.display_title();
            let title = self.truncate(&title, 18, i32::from(row.w) - 32);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &title,
                i32::from(row.x) + 14,
                i32::from(row.y) + 26,
                18,
                self.theme.ink565(),
            );
            let words = hit
                .word_count
                .map(|n| format!("{} 字", format_count(n)))
                .unwrap_or_else(|| "-- 字".to_string());
            let chapters = hit
                .chapter_count
                .map(|n| n.to_string())
                .unwrap_or_else(|| "--".to_string());
            let detail = format!(
                "{} · {} · 共 {} 章{}",
                hit.author.as_deref().unwrap_or("--"),
                words,
                chapters,
                if in_shelf { " · 已在书架" } else { "" }
            );
            let detail = self.truncate(&detail, 14, i32::from(row.w) - 32);
            self.fonts.draw_text(
                &mut self.framebuffer,
                &detail,
                i32::from(row.x) + 14,
                i32::from(row.y) + 47,
                14,
                self.theme.muted565(),
            );
        }
        self.draw_button(crate::ui::library_page_button_rect(0), "上一页", false);
        self.draw_button(crate::ui::library_page_button_rect(1), "下一页", false);
    }

    /// 一键更新屏：大横幅（标题+本地/远端汇总或进度
    /// 细节）、说明、三键（同步更新·每本100章 / 强制
    /// 下载全部 / 返回书架；失败后第一键变重试更新）。
    /// 进屏不联网，点下载键才阻塞执行、靠回调反复调用
    /// 本方法刷屏；完成/失败后停在本屏等点按。几何与
    /// 命中同在 ui 模块，颜色全走 theme token。
    pub fn render_update(&mut self, headline: &str, detail: &str, failed: bool, downloading: bool) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("一键更新");
        let banner = crate::ui::update_banner_rect();
        let (bg, fg) = if failed {
            (self.theme.banner_bg565(), self.theme.banner_fg565())
        } else {
            (self.theme.accent565(), self.theme.on_accent565())
        };
        self.framebuffer.fill_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            bg,
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        let headline = self.truncate(headline, 24, i32::from(banner.w) - 24);
        self.draw_centered(&headline, i32::from(banner.y) + 40, 24, fg);
        // 细节（尤其失败原因）可能较长：15px 折两行放得下
        // 就大字画；放不下改 13px 折三行，仍放不下第三行
        // 带省略号明示，不许把失败原因尾巴静默丢掉。
        let lines = self.wrap_text(detail, 15, i32::from(banner.w) - 28);
        if lines.len() <= 2 {
            for (i, line) in lines.iter().enumerate() {
                self.draw_centered(line, i32::from(banner.y) + 64 + i as i32 * 20, 15, fg);
            }
        } else {
            let lines = self.wrap_text(detail, 13, i32::from(banner.w) - 28);
            for (i, line) in lines.iter().take(3).enumerate() {
                let line = if i == 2 && lines.len() > 3 {
                    self.truncate(&lines[2..].join(""), 13, i32::from(banner.w) - 28)
                } else {
                    line.clone()
                };
                self.draw_centered(&line, i32::from(banner.y) + 58 + i as i32 * 16, 13, fg);
            }
        }
        self.draw_centered(
            "同步更新每本最多100章 · 强制下载全部不受上限",
            148,
            13,
            self.theme.muted565(),
        );
        let primary = if failed {
            "重试更新"
        } else {
            "同步更新 · 每本100章"
        };
        self.draw_button(crate::ui::update_button_rect(0), primary, true);
        self.draw_button(crate::ui::update_button_rect(1), "强制下载全部", false);
        self.draw_button(crate::ui::update_button_rect(2), "返回书架", false);
        if downloading {
            // 索引批末写：下载全程常驻勿断电横条（按钮
            // 区下方，不遮进度横幅）；完成/失败后消失。
            self.framebuffer.fill_rounded_rect(
                8,
                296,
                i32::from(crate::board::LCD_WIDTH) - 16,
                30,
                reader_core::theme::radius::BUTTON,
                self.theme.accent565(),
            );
            self.draw_centered("下载中，请勿断电或关机", 317, 16, self.theme.on_accent565());
            self.draw_button(crate::ui::cancel_button_rect(), "取消下载", false);
        } else {
            self.draw_centered(
                "更新后自动断开 Wi-Fi 省电 · 失败可重试续跑",
                316,
                12,
                self.theme.muted565(),
            );
        }
    }

    /// 读完下载提醒屏：本地最后一章读完、远端还有时
    /// 弹出。大横幅（本地/远端/还差章数）+ 说明 + 四键
    /// （再下100章 / 强制下载全部 / 返回书架 / 继续
    /// 停留，文案取 DownloadChoice::label）。不自动
    /// 联网，点下载键才走同步更新（main 分发）；几何
    /// 与命中同在 ui 模块，颜色全走 theme token，
    /// 深色模式不漏浅色块。
    pub fn render_download_prompt(&mut self, session: &reader_core::ReadingSession) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("本地已读完");
        let banner = crate::ui::update_banner_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            self.theme.accent565(),
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        self.draw_centered(
            "已读完本地最后一章",
            i32::from(banner.y) + 40,
            24,
            self.theme.on_accent565(),
        );
        if let Some(prompt) = session.download_prompt() {
            // 两行定版（书名 / 本地·远端章数），不靠折行
            // 免得把章数数字拆到两行（如远端 12 折成 1/2）。
            let lines = [
                format!("《{}》", session.book_title()),
                format!(
                    "本地{}章 / 远端{}章，还差{}章",
                    prompt.local_chapters,
                    prompt.remote_chapters,
                    prompt.remaining()
                ),
            ];
            for (i, line) in lines.iter().enumerate() {
                let line = self.truncate(line, 15, i32::from(banner.w) - 28);
                self.draw_centered(
                    &line,
                    i32::from(banner.y) + 64 + i as i32 * 20,
                    15,
                    self.theme.on_accent565(),
                );
            }
        }
        self.draw_centered("不自动联网 · 点选后才下载", 148, 13, self.theme.muted565());
        for (index, choice) in [
            reader_core::DownloadChoice::Next100,
            reader_core::DownloadChoice::ForceAll,
            reader_core::DownloadChoice::BackToShelf,
            reader_core::DownloadChoice::Stay,
        ]
        .iter()
        .enumerate()
        {
            self.draw_button(
                crate::ui::download_prompt_button_rect(index),
                choice.label(),
                index == 0,
            );
        }
    }

    /// 通用阻塞进度屏（连 Wi-Fi/搜索中）：大横幅标题+
    /// 细节，阻塞期间回调刷屏，无按钮（不可取消）。
    pub fn render_progress(&mut self, headline: &str, detail: &str) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("请稍候");
        let banner = crate::ui::update_banner_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            self.theme.accent565(),
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(banner.x),
            i32::from(banner.y),
            i32::from(banner.w),
            i32::from(banner.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        let headline = self.truncate(headline, 24, i32::from(banner.w) - 24);
        self.draw_centered(
            &headline,
            i32::from(banner.y) + 40,
            24,
            self.theme.on_accent565(),
        );
        let lines = self.wrap_text(detail, 15, i32::from(banner.w) - 28);
        for (i, line) in lines.iter().take(2).enumerate() {
            self.draw_centered(
                line,
                i32::from(banner.y) + 64 + i as i32 * 20,
                15,
                self.theme.on_accent565(),
            );
        }
    }

    /// 按像素宽折行（中文逐字、英文逐字均可断，够横幅用）。
    fn wrap_text(&self, text: &str, px: u8, max_w: i32) -> Vec<String> {
        let mut lines = Vec::new();
        let mut current = String::new();
        for ch in text.chars() {
            let candidate = format!("{current}{ch}");
            if !current.is_empty() && self.fonts.text_width(&candidate, px) > max_w {
                lines.push(current);
                current = String::from(ch);
            } else {
                current = candidate;
            }
        }
        if !current.is_empty() {
            lines.push(current);
        }
        lines
    }

    /// 搜索屏：关键词框 + 英文上屏键 + 拼音候选栏
    /// （缓冲拼音 + 候选大键 + 翻页）+ 英文键盘。
    /// 字母进拼音缓冲、点候选上屏（main 分发）；
    /// 确认键开始搜索。几何在 ui 模块与命中共用。
    pub fn render_search_keyboard(
        &mut self,
        input: &reader_core::TextInput,
        ime: &reader_core::PinyinIme,
        error: Option<&str>,
        precondition: Option<&str>,
    ) {
        // 门控外绘制改帧缓冲：作废签名基线（见 redraw_gate 字段注释）。
        self.redraw_gate.invalidate();
        use reader_core::keyboard::{KeyKind, ShiftState};
        self.framebuffer.fill(self.theme.bg565());
        self.draw_top_bar("搜索小说");
        if let Some(hint) = precondition {
            self.draw_centered(hint, 218, 13, self.theme.accent565());
        }
        // 关键词框：已上屏文本 + 拼音缓冲（强调色尾随显示）。
        let box_rect = crate::ui::search_box_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(box_rect.x),
            i32::from(box_rect.y),
            i32::from(box_rect.w),
            i32::from(box_rect.h),
            reader_core::theme::radius::CARD,
            self.theme.surface565(),
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(box_rect.x),
            i32::from(box_rect.y),
            i32::from(box_rect.w),
            i32::from(box_rect.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        let baseline = i32::from(box_rect.y) + 34;
        if input.is_empty() && ime.is_empty() {
            self.fonts.draw_text(
                &mut self.framebuffer,
                "书名/作者/拼音",
                i32::from(box_rect.x) + 12,
                baseline,
                16,
                self.theme.muted565(),
            );
        } else {
            // 拼音缓冲必须整段留在框内：先按框内宽钳制
            // 缓冲本身（缓冲最长 24 字母，19px 下远超
            // 196px 框宽），再给它预留宽度截已上屏文本
            // 的尾部——反过来画会让缓冲溢出框外压住
            // 「英文上屏」键。
            let inner_w = i32::from(box_rect.w) - 24;
            let ime_shown = if ime.is_empty() {
                String::new()
            } else {
                self.tail_text(ime.input(), 19, inner_w)
            };
            let ime_reserved = if ime_shown.is_empty() {
                0
            } else {
                self.fonts.text_width(&ime_shown, 19) + 4
            };
            let shown = self.tail_text(input.text(), 19, (inner_w - ime_reserved).max(0));
            let end_x = self.fonts.draw_text(
                &mut self.framebuffer,
                &shown,
                i32::from(box_rect.x) + 12,
                baseline,
                19,
                self.theme.ink565(),
            );
            if !ime_shown.is_empty() {
                let gap = if shown.is_empty() { 0 } else { 4 };
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    &ime_shown,
                    end_x + gap,
                    baseline,
                    19,
                    self.theme.accent565(),
                );
            }
        }
        self.draw_button(crate::ui::search_english_rect(), "英文上屏", false);

        // 候选栏：上页 / 候选大键 / 下页；无缓冲时显示用法。
        let bar = crate::ui::search_candidate_bar_rect();
        self.framebuffer.fill_rounded_rect(
            i32::from(bar.x),
            i32::from(bar.y),
            i32::from(bar.w),
            i32::from(bar.h),
            reader_core::theme::radius::CARD,
            self.theme.nav_bg565(),
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(bar.x),
            i32::from(bar.y),
            i32::from(bar.w),
            i32::from(bar.h),
            reader_core::theme::radius::CARD,
            self.theme.border565(),
        );
        if ime.is_empty() {
            let hint = error.unwrap_or("打拼音点字上屏 · 英文点右上「英文上屏」");
            let hint = self.truncate(hint, 14, i32::from(bar.w) - 24);
            self.draw_centered(&hint, i32::from(bar.y) + 29, 14, self.theme.muted565());
        } else {
            for (index, label) in ["上页", "下页"].iter().enumerate() {
                let rect = crate::ui::search_candidate_page_rect(index);
                let enabled = if index == 0 {
                    ime.has_prev_page()
                } else {
                    ime.has_next_page()
                };
                self.framebuffer.fill_rounded_rect(
                    i32::from(rect.x),
                    i32::from(rect.y),
                    i32::from(rect.w),
                    i32::from(rect.h),
                    reader_core::theme::radius::CARD,
                    self.theme.surface565(),
                );
                self.framebuffer.stroke_rounded_rect(
                    i32::from(rect.x),
                    i32::from(rect.y),
                    i32::from(rect.w),
                    i32::from(rect.h),
                    reader_core::theme::radius::CARD,
                    self.theme.border565(),
                );
                let color = if enabled {
                    self.theme.ink565()
                } else {
                    self.theme.muted565()
                };
                // 候选栏压矮到 38px 后两字横排（15px×2 放得下 40px 宽）。
                let tw = self.fonts.text_width(label, 15);
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    label,
                    i32::from(rect.x) + (i32::from(rect.w) - tw) / 2,
                    i32::from(rect.y) + 29,
                    15,
                    color,
                );
            }
            if ime.candidates().is_empty() {
                self.draw_centered(
                    "无候选，退格修改拼音",
                    i32::from(bar.y) + 29,
                    14,
                    self.theme.accent565(),
                );
            }
            for (index, candidate) in ime.candidates().iter().enumerate() {
                let rect = crate::ui::search_candidate_rect(index);
                self.framebuffer.fill_rounded_rect(
                    i32::from(rect.x),
                    i32::from(rect.y),
                    i32::from(rect.w),
                    i32::from(rect.h),
                    reader_core::theme::radius::CARD,
                    self.theme.surface565(),
                );
                self.framebuffer.stroke_rounded_rect(
                    i32::from(rect.x),
                    i32::from(rect.y),
                    i32::from(rect.w),
                    i32::from(rect.h),
                    reader_core::theme::radius::CARD,
                    self.theme.border565(),
                );
                let s = candidate.ch.to_string();
                let tw = self.fonts.text_width(&s, 24);
                self.fonts.draw_text(
                    &mut self.framebuffer,
                    &s,
                    i32::from(rect.x) + (i32::from(rect.w) - tw) / 2,
                    i32::from(rect.y) + 32,
                    24,
                    self.theme.ink565(),
                );
            }
        }

        // 英文键盘（半屏约束，键高 36px）。
        for key in input.layout(crate::ui::search_keyboard_area()) {
            let (bg, fg, border) = match key.kind {
                KeyKind::Normal => (
                    self.theme.surface565(),
                    self.theme.ink565(),
                    self.theme.border565(),
                ),
                KeyKind::Function => (
                    self.theme.nav_bg565(),
                    self.theme.ink565(),
                    self.theme.border565(),
                ),
                KeyKind::ActiveFunction => (
                    self.theme.highlight565(),
                    self.theme.accent565(),
                    self.theme.accent565(),
                ),
                KeyKind::Confirm => (
                    self.theme.accent565(),
                    self.theme.on_accent565(),
                    self.theme.accent565(),
                ),
            };
            // 确认键在搜索屏就是「搜索」。
            let label = if key.key == reader_core::keyboard::TextKey::Confirm {
                "搜索"
            } else {
                &key.label
            };
            self.framebuffer.fill_rounded_rect(
                i32::from(key.rect.x),
                i32::from(key.rect.y),
                i32::from(key.rect.w),
                i32::from(key.rect.h),
                reader_core::theme::radius::KB_KEY,
                bg,
            );
            self.framebuffer.stroke_rounded_rect(
                i32::from(key.rect.x),
                i32::from(key.rect.y),
                i32::from(key.rect.w),
                i32::from(key.rect.h),
                reader_core::theme::radius::KB_KEY,
                border,
            );
            let label_chars = label.chars().count();
            let px: u8 = match label_chars {
                1 => 20,
                2 => 16,
                3..=4 => 14,
                _ => 12,
            };
            let tw = self.fonts.text_width(label, px);
            self.fonts.draw_text(
                &mut self.framebuffer,
                label,
                i32::from(key.rect.x) + (i32::from(key.rect.w) - tw) / 2,
                i32::from(key.rect.y) + i32::from(key.rect.h) / 2 + i32::from(px) * 36 / 100,
                px,
                fg,
            );
            if key.label == "Shift" {
                match input.shift() {
                    ShiftState::Once => self.framebuffer.fill_rect(
                        key.rect.right() - 10,
                        key.rect.y + 4,
                        6,
                        6,
                        self.theme.accent565(),
                    ),
                    ShiftState::Locked => self.framebuffer.fill_rect(
                        key.rect.x + 6,
                        key.rect.bottom() - 6,
                        key.rect.w - 12,
                        3,
                        self.theme.accent565(),
                    ),
                    ShiftState::Off => {}
                }
            }
        }
    }

    // ---- 绘制小件（与 sim 同版式）----

    fn fill_circle(&mut self, cx: i32, cy: i32, r: i32, color: u16) {
        for y in cy - r..=cy + r {
            for x in cx - r..=cx + r {
                if (x - cx) * (x - cx) + (y - cy) * (y - cy) <= r * r {
                    self.framebuffer.blend_pixel(x, y, color, 255);
                }
            }
        }
    }

    fn draw_top_bar(&mut self, title: &str) {
        self.fonts.draw_text(
            &mut self.framebuffer,
            title,
            14,
            24,
            15,
            self.theme.ink565(),
        );
        // 电量是估计值（无电量计，reader-core battery）：
        // 标注「估」不冒充实测；未校准显示占位；低电
        // （<=20%）accent 色提醒充电。
        let (status, color) = match self.battery_percent {
            Some(p) if p <= reader_core::battery::LOW_BATTERY_PERCENT => {
                (format!("电量估 {p}%"), self.theme.accent565())
            }
            Some(p) => (format!("电量估 {p}%"), self.theme.muted565()),
            None => ("电量 --%".to_string(), self.theme.muted565()),
        };
        let w = self.fonts.text_width(&status, 13);
        self.fonts.draw_text(
            &mut self.framebuffer,
            &status,
            i32::from(board::LCD_WIDTH) - 14 - w,
            24,
            13,
            color,
        );
        self.framebuffer
            .fill_rect(0, 35, board::LCD_WIDTH, 1, self.theme.border565());
    }

    fn draw_centered(&mut self, text: &str, baseline: i32, px: u8, color: u16) {
        let w = self.fonts.text_width(text, px);
        self.fonts.draw_text(
            &mut self.framebuffer,
            text,
            (i32::from(board::LCD_WIDTH) - w) / 2,
            baseline,
            px,
            color,
        );
    }

    fn draw_button(&mut self, rect: reader_core::Rect, label: &str, primary: bool) {
        let (bg, fg) = if primary {
            (self.theme.accent565(), self.theme.on_accent565())
        } else {
            (self.theme.surface_container_high565(), self.theme.ink565())
        };
        self.framebuffer.fill_rounded_rect(
            i32::from(rect.x),
            i32::from(rect.y),
            i32::from(rect.w),
            i32::from(rect.h),
            reader_core::theme::radius::CARD,
            bg,
        );
        self.framebuffer.stroke_rounded_rect(
            i32::from(rect.x),
            i32::from(rect.y),
            i32::from(rect.w),
            i32::from(rect.h),
            reader_core::theme::radius::CARD,
            if primary {
                self.theme.accent565()
            } else {
                self.theme.border565()
            },
        );
        // 标签放不下就降字号（96px 三键里的六字标签
        // 16px 正好满宽会贴边裁字），不许溢出键外。
        let px = if self.fonts.text_width(label, 17) <= i32::from(rect.w) - 10 {
            17
        } else if self.fonts.text_width(label, 15) <= i32::from(rect.w) - 10 {
            15
        } else {
            13
        };
        let tw = self.fonts.text_width(label, px);
        self.fonts.draw_text(
            &mut self.framebuffer,
            label,
            i32::from(rect.x) + (i32::from(rect.w) - tw) / 2,
            i32::from(rect.y) + i32::from(rect.h) / 2 + i32::from(px) * 3 / 8,
            px,
            fg,
        );
    }

    fn draw_signal_bars(&mut self, right_x: i32, center_y: i32, bars: u8) {
        let heights = [6i32, 10, 14, 18];
        let total_w = 4 * 5 + 3 * 2;
        let mut x = right_x - total_w;
        for (i, h) in heights.iter().enumerate() {
            let color = if (i as u8) < bars {
                self.theme.ink565()
            } else {
                self.theme.border565()
            };
            self.framebuffer
                .fill_rect(x as u16, (center_y + 9 - h) as u16, 5, *h as u16, color);
            x += 7;
        }
    }

    /// 截断到最大像素宽并加省略号（SSID/地址超长也不能画出屏外）。
    fn truncate(&self, text: &str, px: u8, max_w: i32) -> String {
        if self.fonts.text_width(text, px) <= max_w {
            return text.to_string();
        }
        let mut out = String::new();
        for ch in text.chars() {
            let candidate = format!("{out}{ch}…");
            if self.fonts.text_width(&candidate, px) > max_w {
                break;
            }
            out.push(ch);
        }
        out.push('…');
        out
    }

    /// 输入框显示尾部（光标在末尾，要看得见刚输入的尾巴）。
    fn tail_text(&self, text: &str, px: u8, max_w: i32) -> String {
        if self.fonts.text_width(text, px) <= max_w {
            return text.to_string();
        }
        let chars: Vec<char> = text.chars().collect();
        for start in 0..chars.len() {
            let tail: String = chars[start..].iter().collect();
            if self.fonts.text_width(&tail, px) <= max_w {
                return tail;
            }
        }
        String::new()
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        unsafe {
            let _ = sys::esp_lcd_panel_del(self.panel);
            #[cfg(not(feature = "qemu"))]
            {
                let _ = sys::esp_lcd_panel_io_del(self.io);
                let _ = sys::spi_bus_free(sys::spi_host_device_t_SPI2_HOST);
            }
        }
    }
}

/// 字数千分位（1,234,567），搜索结果行用。
fn format_count(n: u64) -> String {
    let raw = n.to_string();
    let mut out = String::new();
    for (i, ch) in raw.chars().enumerate() {
        if i > 0 && (raw.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}
