//! TF 卡：SDMMC 挂载 FAT 到 /sdcard（方案书 §4、§5.5）。
//!
//! - 旧板 1-bit：CLK=12 / CMD=11 / D0=13，DAT1/DAT2 只有
//!   上拉无 GPIO 无法 4-bit；GPIO10 直连 DAT3/CS 挂载前
//!   拉高保持，否则卡进 SPI 协议模式；
//! - 新板（board-jc4832）4-bit：CLK=5 / CMD=4 /
//!   D0~D3=6/7/2/3，各线板载上拉，width=4（board::SD_WIDTH）；
//! - format_if_mount_failed 永远 false：挂不上就报错，绝不格式化
//!   用户的卡（书和字库都在上面）；
//! - 书签不写 TF（掉电毁 FAT 风险），见 bookmark 模块；
//! - 将来做 TinyUSB MSC 传书时，PC 访问期间固件必须先卸载 FAT，
//!   两边同写必毁文件系统（方案书 §5.5），unmount() 是为那时留的。
//!
//! 结构体手填说明：SDMMC_HOST_DEFAULT() / SDMMC_SLOT_CONFIG_DEFAULT()
//! 是 C 宏，bindgen 翻不了，这里按 IDF 头文件字段逐项填。
//! 已对表 IDF v5.4.3：sdmmc_default_configs.h（HOST/SLOT 宏展开）、
//! sd_protocol_types.h（HOST_FLAG）、driver/sdmmc_host.h（SLOT_FLAG）。
//! TODO(上板验证): 卡识别失败时先降 max_freq_khz 到 10MHz 再查上拉。

use core::ffi::CStr;
use core::ptr;

use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

pub const MOUNT_POINT: &CStr = c"/sdcard";

// SDMMC_HOST_FLAG_* / SDMMC_SLOT_FLAG_* 在头文件里是 BIT(n) 宏，
// bindgen 不生成对应常量，按头文件位号在此定义（不要凭记忆改位号）：
//   sd_protocol_types.h: HOST_FLAG_1BIT=BIT(0)、DEINIT_ARG=BIT(5)
//   driver/sdmmc_host.h: SLOT_FLAG_INTERNAL_PULLUP=BIT(0)
const SDMMC_HOST_FLAG_1BIT: u32 = 1 << 0;
const SDMMC_HOST_FLAG_4BIT: u32 = 1 << 1;
const SDMMC_HOST_FLAG_DEINIT_ARG: u32 = 1 << 5;
const SDMMC_SLOT_FLAG_INTERNAL_PULLUP: u32 = 1 << 0;

pub struct SdCard {
    card: *mut sys::sdmmc_card_t,
    mounted: bool,
}

impl SdCard {
    /// 旧板先拉高 GPIO10（DAT3/CS），再以 board::SD_WIDTH
    /// 宽度（旧板 1-bit / 新板 4-bit）挂载。
    /// 失败（无卡/卡坏/FAT 损坏）返回 Err，调用方降级为无书模式，
    /// 不要 panic——没插卡也应该能开机看日志。
    pub fn mount() -> Result<Self> {
        unsafe {
            // 旧板 DAT3/CS 保持高电平（1-bit 模式硬要求）；
            // 新板 D3 是数据线、SD_D3_CS_HOLD_HIGH=-1 不驱动。
            if board::SD_D3_CS_HOLD_HIGH >= 0 {
                check(sys::gpio_set_direction(
                    board::SD_D3_CS_HOLD_HIGH,
                    sys::gpio_mode_t_GPIO_MODE_OUTPUT,
                ))?;
                check(sys::gpio_set_level(board::SD_D3_CS_HOLD_HIGH, 1))?;
            }

            // 等价于 SDMMC_HOST_DEFAULT() 后改 1-bit：宏展开的函数
            // 指针表逐项照填，只把 flags 的 8/4BIT/DDR 去掉（本板
            // DAT1~3 无 GPIO、width 写死 1，宣告 4/8-bit 只会误导
            // 驱动去试宽总线）。DEINIT_ARG 必须保留：它决定驱动按
            // deinit_p(slot) 还是 deinit() 调用下面的 union 成员，
            // 两边不一致会以错误签名调用函数指针。
            let mut host: sys::sdmmc_host_t = core::mem::zeroed();
            host.flags = if board::SD_WIDTH >= 4 {
                SDMMC_HOST_FLAG_1BIT | SDMMC_HOST_FLAG_4BIT
            } else {
                SDMMC_HOST_FLAG_1BIT
            } | SDMMC_HOST_FLAG_DEINIT_ARG;
            // SDMMC_HOST_SLOT_1 / SDMMC_FREQ_DEFAULT 在 bindings 里是
            // u32，结构体字段是 c_int，显式转换。
            host.slot = sys::SDMMC_HOST_SLOT_1 as i32;
            host.max_freq_khz = sys::SDMMC_FREQ_DEFAULT as i32;
            host.io_voltage = 3.3;
            host.driver_strength = sys::sdmmc_driver_strength_t_SDMMC_DRIVER_STRENGTH_B;
            host.current_limit = sys::sdmmc_current_limit_t_SDMMC_CURRENT_LIMIT_200MA;
            host.init = Some(sys::sdmmc_host_init);
            host.set_bus_width = Some(sys::sdmmc_host_set_bus_width);
            host.get_bus_width = Some(sys::sdmmc_host_get_slot_width);
            host.set_bus_ddr_mode = Some(sys::sdmmc_host_set_bus_ddr_mode);
            host.set_card_clk = Some(sys::sdmmc_host_set_card_clk);
            host.set_cclk_always_on = Some(sys::sdmmc_host_set_cclk_always_on);
            host.do_transaction = Some(sys::sdmmc_host_do_transaction);
            // deinit/deinit_p 是 C union 别名（__bindgen_anon_1）；
            // 与 DEINIT_ARG 配套的是 deinit_p + sdmmc_host_deinit_slot。
            host.__bindgen_anon_1.deinit_p = Some(sys::sdmmc_host_deinit_slot);
            host.io_int_enable = Some(sys::sdmmc_host_io_int_enable);
            host.io_int_wait = Some(sys::sdmmc_host_io_int_wait);
            host.command_timeout_ms = 0;
            host.get_real_freq = Some(sys::sdmmc_host_get_real_freq);
            host.input_delay_phase = sys::sdmmc_delay_phase_t_SDMMC_DELAY_PHASE_0;
            host.set_input_delay = Some(sys::sdmmc_host_set_input_delay);
            // dma_aligned_buffer / pwr_ctrl_handle 保持 zeroed 的 null，
            // 与宏展开一致。
            host.get_dma_info = Some(sys::sdmmc_host_get_dma_info);
            host.is_slot_set_to_uhs1 = Some(sys::sdmmc_host_is_slot_set_to_uhs1);

            // 等价于 SDMMC_SLOT_CONFIG_DEFAULT() 后填本板引脚 + width=1。
            // 未接的 d1~d7/cd/wp 填 -1（GPIO_NUM_NC），千万不能留
            // zeroed 的 0（BOOT 脚），更不能照抄宏的 S3 默认脚
            // （d4~d7=GPIO33~36 是 Octal PSRAM 占用脚）。
            let mut slot: sys::sdmmc_slot_config_t = core::mem::zeroed();
            slot.clk = board::SD_CLK;
            slot.cmd = board::SD_CMD;
            slot.d0 = board::SD_D0;
            slot.d1 = board::SD_D1;
            slot.d2 = board::SD_D2;
            slot.d3 = board::SD_D3;
            slot.d4 = -1;
            slot.d5 = -1;
            slot.d6 = -1;
            slot.d7 = -1;
            // cd/wp 与 gpio_cd/gpio_wp 是 C union 别名
            // （bindgen 生成 __bindgen_anon_1/2），只填 cd/wp。
            slot.__bindgen_anon_1.cd = -1;
            slot.__bindgen_anon_2.wp = -1;
            slot.width = board::SD_WIDTH;
            // 板上 CMD/D0 上拉情况未核实，先开内部上拉兜底；
            // TODO(上板验证): 原理图核对外部上拉后决定是否去掉。
            slot.flags = SDMMC_SLOT_FLAG_INTERNAL_PULLUP;

            let mut mount_config: sys::esp_vfs_fat_mount_config_t = core::mem::zeroed();
            mount_config.format_if_mount_failed = false;
            mount_config.max_files = 5;
            mount_config.allocation_unit_size = 16 * 1024;

            let mut card: *mut sys::sdmmc_card_t = ptr::null_mut();
            // slot_config 参数在 C 里是 const void*（SDMMC/SDSPI 共用
            // 同一入口、靠 host.flags 区分），bindings 亦然。
            check(sys::esp_vfs_fat_sdmmc_mount(
                MOUNT_POINT.as_ptr(),
                &host,
                &slot as *const _ as *const core::ffi::c_void,
                &mount_config,
                &mut card,
            ))?;

            log::info!(
                "sdcard mounted at {} (SDMMC {}-bit CLK={} CMD={} D0={})",
                board::SD_WIDTH,
                MOUNT_POINT.to_str().unwrap_or("/sdcard"),
                board::SD_CLK,
                board::SD_CMD,
                board::SD_D0
            );
            Ok(Self {
                card,
                mounted: true,
            })
        }
    }

    /// 卸载 FAT 并释放卡句柄。MSC 传书交接、深睡前刷盘都走这里。
    pub fn unmount(&mut self) -> Result<()> {
        if !self.mounted {
            return Ok(());
        }
        unsafe {
            check(sys::esp_vfs_fat_sdcard_unmount(
                MOUNT_POINT.as_ptr(),
                self.card,
            ))?;
        }
        self.mounted = false;
        self.card = ptr::null_mut();
        log::info!("sdcard unmounted");
        Ok(())
    }
}

impl Drop for SdCard {
    fn drop(&mut self) {
        if let Err(e) = self.unmount() {
            log::warn!("sdcard unmount on drop failed: {e:?}");
        }
    }
}
