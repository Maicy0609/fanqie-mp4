//! TF 卡：SDMMC 1-bit 挂载 FAT 到 /sdcard（方案书 §4、§5.5）。
//!
//! - 引脚 CLK=12 / CMD=11 / D0=13；DAT1/DAT2 只有上拉、无 GPIO，
//!   无法 4-bit，width 必须写死 1；
//! - GPIO10 直连 DAT3/CS，挂载前拉高并保持，否则卡进 SPI 协议模式；
//! - format_if_mount_failed 永远 false：挂不上就报错，绝不格式化
//!   用户的卡（书和字库都在上面）；
//! - 书签不写 TF（掉电毁 FAT 风险），见 bookmark 模块；
//! - 将来做 TinyUSB MSC 传书时，PC 访问期间固件必须先卸载 FAT，
//!   两边同写必毁文件系统（方案书 §5.5），unmount() 是为那时留的。
//!
//! 结构体手填说明：SDMMC_HOST_DEFAULT() / SDMMC_SLOT_CONFIG_DEFAULT()
//! 是 C 宏，bindgen 翻不了，这里按 IDF 头文件字段逐项填。
//! TODO(上板验证): host 函数指针表与 slot flags 与所用 IDF v5.5.5
//! 头文件逐项对表；卡识别失败时先降 max_freq_khz 到 10MHz 再查上拉。

use core::ffi::CStr;
use core::ptr;

use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

pub const MOUNT_POINT: &CStr = c"/sdcard";

pub struct SdCard {
    card: *mut sys::sdmmc_card_t,
    mounted: bool,
}

impl SdCard {
    /// 拉高 GPIO10（DAT3/CS）后以 SDMMC 1-bit 挂载。
    /// 失败（无卡/卡坏/FAT 损坏）返回 Err，调用方降级为无书模式，
    /// 不要 panic——没插卡也应该能开机看日志。
    pub fn mount() -> Result<Self> {
        unsafe {
            // DAT3/CS 保持高电平（1-bit 模式硬要求）。
            check(sys::gpio_set_direction(
                board::SD_D3_CS_HOLD_HIGH,
                sys::gpio_mode_t_GPIO_MODE_OUTPUT,
            ))?;
            check(sys::gpio_set_level(board::SD_D3_CS_HOLD_HIGH, 1))?;

            // 等价于 SDMMC_HOST_DEFAULT() 后改 1-bit：
            // slot=1、max_freq=SDMMC_FREQ_DEFAULT(20MHz)、io_voltage=3.3、
            // 函数指针表指向 sdmmc_host_* 实现。
            let mut host: sys::sdmmc_host_t = core::mem::zeroed();
            host.flags = sys::SDMMC_HOST_FLAG_1BIT;
            host.slot = sys::SDMMC_HOST_SLOT_1;
            host.max_freq_khz = sys::SDMMC_FREQ_DEFAULT;
            host.io_voltage = 3.3;
            host.init = Some(sys::sdmmc_host_init);
            host.set_bus_width = Some(sys::sdmmc_host_set_bus_width);
            host.get_bus_width = Some(sys::sdmmc_host_get_slot_width);
            host.set_bus_ddr_mode = Some(sys::sdmmc_host_set_bus_ddr_mode);
            host.set_card_clk = Some(sys::sdmmc_host_set_card_clk);
            host.do_transaction = Some(sys::sdmmc_host_do_transaction);
            host.deinit = Some(sys::sdmmc_host_deinit);
            host.io_int_enable = Some(sys::sdmmc_host_io_int_enable);
            host.io_int_wait = Some(sys::sdmmc_host_io_int_wait);
            host.command_timeout_ms = 0;

            // 等价于 SDMMC_SLOT_CONFIG_DEFAULT() 后填本板引脚 + width=1。
            // 未接的 d1/d2/d3/cd/wp 填 -1（GPIO_NUM_NC），
            // 千万不能留 zeroed 的 0，那是 BOOT 脚。
            let mut slot: sys::sdmmc_slot_config_t = core::mem::zeroed();
            slot.clk = board::SD_CLK;
            slot.cmd = board::SD_CMD;
            slot.d0 = board::SD_D0;
            slot.d1 = -1;
            slot.d2 = -1;
            slot.d3 = -1;
            slot.cd = -1;
            slot.wp = -1;
            slot.width = 1;
            // 板上 CMD/D0 上拉情况未核实，先开内部上拉兜底；
            // TODO(上板验证): 原理图核对外部上拉后决定是否去掉。
            slot.flags = sys::SDMMC_SLOT_FLAG_INTERNAL_PULLUP;

            let mut mount_config: sys::esp_vfs_fat_mount_config_t = core::mem::zeroed();
            mount_config.format_if_mount_failed = false;
            mount_config.max_files = 5;
            mount_config.allocation_unit_size = 16 * 1024;

            let mut card: *mut sys::sdmmc_card_t = ptr::null_mut();
            check(sys::esp_vfs_fat_sdmmc_mount(
                MOUNT_POINT.as_ptr(),
                &host,
                &slot,
                &mount_config,
                &mut card,
            ))?;

            log::info!(
                "sdcard mounted at {} (SDMMC 1-bit CLK={} CMD={} D0={})",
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
