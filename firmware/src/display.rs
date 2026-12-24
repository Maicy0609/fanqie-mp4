//! 显示：AXS15231B QSPI 320×480，自绘整帧刷新（方案书 §5.1/§5.2）。
//!
//! ## 已知坑（写代码前必读，全部来自方案书 §5.1/§5.2）
//!
//! 1. **组件默认初始化表同板黑屏**：`espressif/esp_lcd_axs15231b`
//!    的默认 init 表针对另一块屏、以 0x22 ALLPOFF 结尾，本板实测
//!    黑屏。必须经 `vendor_config.init_cmds` 换 Guition 板级寄存器表。
//!    板级表目前是 TODO 占位（见 GUITION_INIT_CMDS），来源待厂家
//!    demo 提取，**不要编造寄存器值**。占位为空时驱动走默认表，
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

/// 条带行数：max_transfer_sz 与之匹配（20~60 行区间内取 40）。
#[cfg_attr(feature = "qemu", allow(dead_code))]
pub const STRIP_ROWS: u16 = 40;
/// SPI 像素时钟。方案书 §5.2 传输预算按 40MHz QSPI 算
/// （整帧纯传输约 15.4ms）。
#[cfg(not(feature = "qemu"))]
const PCLK_HZ: u32 = 40_000_000;

/// Guition 板级初始化命令表 —— **TODO 占位，当前为空**。
///
/// 来源待厂家 demo 提取（Guition JC3248W535 Arduino/LVGL demo 的
/// init 序列），提取时逐条注明出处文件与版本。禁止凭同类屏
/// （如 Waveshare 同驱动板）寄存器值填充——默认表黑屏已经证明
/// 同驱动不同屏的表不能套用。
///
/// 填表时的结构体形状（axs15231b_lcd_init_cmd_t，已对表组件头）：
/// `{ cmd: c_int, data: *const c_void, data_bytes: usize, delay_ms: c_uint }`，
/// data 指向 'static 字节数组。空表时 vendor_config 传 null+0，
/// 驱动回退默认表（预期黑屏，见模块头坑 1）。
///
/// 外层包一层是因为结构体含裸指针、本身不是 Sync，不能直接放
/// static；init 表是只读常量、data 只指向 'static 字节数组，
/// 跨线程共享只读引用安全，故手动 impl Sync（不是绕类型检查，
/// 是把这条只读不变式写明）。
#[cfg(not(feature = "qemu"))]
struct InitCmds(&'static [sys::axs15231b_lcd_init_cmd_t]);
// SAFETY: 表与 data 指向的字节数组都是 'static 只读数据，
// 驱动只在 panel_init 期间读取，不会通过该指针写入。
#[cfg(not(feature = "qemu"))]
unsafe impl Sync for InitCmds {}
#[cfg(not(feature = "qemu"))]
static GUITION_INIT_CMDS: InitCmds = InitCmds(&[]);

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
        fb.fill(0xFFFF);
        Ok(fb)
    }

    pub fn as_mut_slice(&mut self) -> &mut [u16] {
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }

    pub fn fill(&mut self, rgb565: u16) {
        self.as_mut_slice().fill(rgb565);
    }

    /// 写单个像素。TODO(上板验证): RGB565 字节序——若实测颜色
    /// 整体错位（红蓝互换/高低字节反），在这里统一 swap_bytes，
    /// 不要在各绘制函数里散改。
    pub fn set_pixel(&mut self, x: u16, y: u16, rgb565: u16) {
        if x < board::LCD_WIDTH && y < board::LCD_HEIGHT {
            let idx = y as usize * board::LCD_WIDTH as usize + x as usize;
            self.as_mut_slice()[idx] = rgb565;
        }
    }

    /// 填充矩形（占位渲染与将来自绘 UI 的基础原语）。
    pub fn fill_rect(&mut self, x: u16, y: u16, w: u16, h: u16, rgb565: u16) {
        let x_end = (x + w).min(board::LCD_WIDTH);
        let y_end = (y + h).min(board::LCD_HEIGHT);
        for yy in y..y_end {
            for xx in x..x_end {
                self.set_pixel(xx, yy, rgb565);
            }
        }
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
}

impl Display {
    /// 初始化 QSPI 总线 → panel IO → AXS15231B panel → 开屏。
    /// 背光不在这里开：调用方先 flush 首帧、再开背光，
    /// 避免上电闪白/闪花（深睡唤醒同理，方案书 §5.3）。
    /// QEMU 冒烟：虚拟 RGB 面板（esp_lcd_qemu_rgb，docs/qemu.md）。
    /// 帧缓冲与 render_* 与真机共用，flush 走同一条 draw_bitmap
    /// 条带路径；disp_on_off 该驱动返回 NOT_SUPPORTED，见下。
    #[cfg(feature = "qemu")]
    pub fn new() -> Result<Self> {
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
    pub fn new() -> Result<Self> {
        if GUITION_INIT_CMDS.0.is_empty() {
            log::warn!(
                "GUITION_INIT_CMDS is empty (TODO): using component default \
                 init table, which is known to black-screen on this board"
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
            io_config.spi_mode = 3;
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
            let mut vendor: sys::axs15231b_vendor_config_t = core::mem::zeroed();
            if GUITION_INIT_CMDS.0.is_empty() {
                vendor.init_cmds = ptr::null();
                vendor.init_cmds_size = 0;
            } else {
                vendor.init_cmds = GUITION_INIT_CMDS.0.as_ptr();
                // init_cmds_size 是 u16；板级 init 表条数远小于 65535。
                vendor.init_cmds_size = GUITION_INIT_CMDS.0.len() as u16;
            }
            vendor.flags.set_use_qspi_interface(1);

            let mut panel_config: sys::esp_lcd_panel_dev_config_t = core::mem::zeroed();
            // RST 与 EN 同网，无法独立复位。
            panel_config.reset_gpio_num = -1;
            // rgb_ele_order 与 color_space/rgb_endian 是 C union 别名
            // （bindgen 生成 __bindgen_anon_1），只填 rgb_ele_order。
            panel_config.__bindgen_anon_1.rgb_ele_order =
                sys::lcd_rgb_element_order_t_LCD_RGB_ELEMENT_ORDER_RGB;
            panel_config.bits_per_pixel = 16;
            // vendor_config 字段是 *mut c_void；vendor 活到
            // esp_lcd_new_panel_axs15231b 返回为止，驱动在此期间读取。
            panel_config.vendor_config = &mut vendor as *mut _ as *mut core::ffi::c_void;

            let mut panel: sys::esp_lcd_panel_handle_t = ptr::null_mut();
            check(sys::esp_lcd_new_panel_axs15231b(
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
            };
            display.set_display_on(true)?;
            log::info!(
                "display: AXS15231B QSPI {}x{} @{}MHz, strip {} rows",
                board::LCD_WIDTH,
                board::LCD_HEIGHT,
                PCLK_HZ / 1_000_000,
                STRIP_ROWS
            );
            Ok(display)
        }
    }

    /// 开/关屏。**注意组件 disp_on_off 语义反转**（false=开屏），
    /// 这里取反封装，调用方按正常语义传参。见模块头坑 2。
    // qemu 分支 return 后真机代码被 cfg 掉，clippy 看成多余 return。
    #[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
    pub fn set_display_on(&mut self, on: bool) -> Result<()> {
        // QEMU 虚拟面板 disp_on_off 返回 ESP_ERR_NOT_SUPPORTED
        // （组件源码实测），冒烟构建直接空操作。
        #[cfg(feature = "qemu")]
        {
            let _ = on;
            return Ok(());
        }
        #[cfg(not(feature = "qemu"))]
        unsafe {
            check(sys::esp_lcd_panel_disp_on_off(self.panel, !on))?;
        }
        #[cfg(not(feature = "qemu"))]
        Ok(())
    }

    /// 整帧刷新：整宽条带自上而下连续发送（QSPI 唯一正确路径，
    /// 见模块头坑 3）。条带行数与 max_transfer_sz 匹配。
    #[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
    pub fn flush_full_frame(&mut self) -> Result<()> {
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
        #[cfg(not(feature = "qemu"))]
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

    /// 占位渲染：白底 + 边框 + 中线，验证整帧路径与方向。
    /// TODO: 换成真正的排版渲染（字库在 TF，见方案书 §5.2）。
    pub fn render_placeholder(&mut self) {
        let fb = &mut self.framebuffer;
        fb.fill(0xFFFF);
        fb.fill_rect(0, 0, board::LCD_WIDTH, 4, 0x0000);
        fb.fill_rect(0, board::LCD_HEIGHT - 4, board::LCD_WIDTH, 4, 0x0000);
        fb.fill_rect(0, 0, 4, board::LCD_HEIGHT, 0x0000);
        fb.fill_rect(board::LCD_WIDTH - 4, 0, 4, board::LCD_HEIGHT, 0x0000);
        // 翻页热区分界线：左右各占屏宽 1/3，中间菜单区（见 ui 模块）。
        fb.fill_rect(
            crate::ui::PAGE_PREV_ZONE_W - 1,
            0,
            2,
            board::LCD_HEIGHT,
            0x8410,
        );
        fb.fill_rect(
            crate::ui::PAGE_NEXT_ZONE_X - 1,
            0,
            2,
            board::LCD_HEIGHT,
            0x8410,
        );
    }

    /// 设置页占位渲染：米白底 + Wi-Fi 相关三行色块。
    /// TODO: 字库接入后画行标题/值（Wi-Fi 状态、扫描时长
    /// 档位、服务器地址）；现在只有色块，靠串口日志确认状态，
    /// 不要把色块当成设置页已完成。
    pub fn render_settings_placeholder(&mut self) {
        let fb = &mut self.framebuffer;
        fb.fill(crate::ui::COLOR_BG_MI_WHITE);
        fb.fill_rect(
            0,
            0,
            board::LCD_WIDTH,
            crate::ui::STATUS_BAR_H,
            crate::ui::COLOR_BORDER,
        );
        for index in 0..crate::ui::SETTINGS_ROWS.len() {
            let (x, y, w, h) = crate::ui::settings_row_rect(index);
            fb.fill_rect(x, y, w, h, 0xFFFF);
            fb.fill_rect(x, y, w, 2, crate::ui::COLOR_BORDER);
            fb.fill_rect(x, y + h - 2, w, 2, crate::ui::COLOR_BORDER);
        }
    }

    /// Wi-Fi 屏占位渲染：按 WifiFlow 状态画对应子屏的色块
    /// （扫描按钮/网络行/状态按钮/键盘格），几何全部来自
    /// reader-core，与 ui::wifi_tap_at 命中共用同一套。
    /// TODO: 字库接入后画 SSID/信号格/提示文字/密码圆点；
    /// 现在网络行只按信号格数画色条长度，状态靠日志确认。
    pub fn render_wifi_placeholder(&mut self, flow: &reader_core::WifiFlow) {
        use reader_core::wifi::{
            wifi_back_button_rect, wifi_row_rect, wifi_scan_button_rect, wifi_server_button_rect,
            wifi_status_button_rect, WifiState, WIFI_VISIBLE_ROWS,
        };
        let fb = &mut self.framebuffer;
        fb.fill(crate::ui::COLOR_BG_MI_WHITE);
        fb.fill_rect(0, 0, board::LCD_WIDTH, 30, crate::ui::COLOR_BORDER);
        match flow.state() {
            WifiState::Idle | WifiState::Scanning => {
                let scan = wifi_scan_button_rect();
                let scan_color = if flow.state() == WifiState::Scanning {
                    crate::ui::COLOR_ACCENT
                } else {
                    0xFFFF
                };
                fb.fill_rect(scan.x, scan.y, scan.w, scan.h, scan_color);
                for visible in 0..WIFI_VISIBLE_ROWS {
                    let Some(network) = flow.networks().get(flow.scroll_offset() + visible) else {
                        break;
                    };
                    let row = wifi_row_rect(visible);
                    fb.fill_rect(row.x, row.y, row.w, row.h, 0xFFFF);
                    // 信号色条：格数 0..=4 → 宽 0..=80px。
                    let bars_w = u16::from(network.signal_bars()) * 20;
                    if bars_w > 0 {
                        fb.fill_rect(
                            row.x + row.w - bars_w - 8,
                            row.y + row.h - 10,
                            bars_w,
                            4,
                            crate::ui::COLOR_ACCENT,
                        );
                    }
                    if flow.is_connected(&network.ssid) {
                        fb.fill_rect(row.x, row.y, 6, row.h, crate::ui::COLOR_ACCENT);
                    }
                }
                for rect in [wifi_back_button_rect(), wifi_server_button_rect()] {
                    fb.fill_rect(rect.x, rect.y, rect.w, rect.h, 0xFFFF);
                }
            }
            WifiState::EnteringPassword => {
                if let Some(keyboard) = flow.keyboard() {
                    self.render_keyboard_placeholder(keyboard);
                }
            }
            WifiState::Connecting | WifiState::Connected | WifiState::Failed => {
                for index in 0..crate::ui::wifi_status_button_count(flow.state()) {
                    let rect = wifi_status_button_rect(index);
                    fb.fill_rect(rect.x, rect.y, rect.w, rect.h, 0xFFFF);
                }
            }
        }
    }

    /// 英文键盘占位渲染（密码/服务器地址共用）：输入框 +
    /// 键格色块，确认键强调色、功能键边框色。
    /// TODO: 字库接入后画键面标签与输入文本（密码圆点）。
    pub fn render_keyboard_placeholder(&mut self, keyboard: &reader_core::TextInput) {
        use reader_core::keyboard::{input_box_rect, keyboard_area, KeyKind};
        let fb = &mut self.framebuffer;
        fb.fill(crate::ui::COLOR_BG_MI_WHITE);
        fb.fill_rect(0, 0, board::LCD_WIDTH, 30, crate::ui::COLOR_BORDER);
        let input = input_box_rect();
        fb.fill_rect(input.x, input.y, input.w, input.h, 0xFFFF);
        // 已输入长度色条（密码也只显示长度，不回显内容）。
        let len_w = (keyboard.len_chars() as u16 * 4).min(input.w - 16);
        if len_w > 0 {
            fb.fill_rect(
                input.x + 8,
                input.y + input.h - 10,
                len_w,
                4,
                crate::ui::COLOR_INK,
            );
        }
        for key in keyboard.layout(keyboard_area()) {
            let color = match key.kind {
                KeyKind::Normal => 0xFFFF,
                KeyKind::Function => crate::ui::COLOR_BORDER,
                KeyKind::ActiveFunction | KeyKind::Confirm => crate::ui::COLOR_ACCENT,
            };
            fb.fill_rect(key.rect.x, key.rect.y, key.rect.w, key.rect.h, color);
        }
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
