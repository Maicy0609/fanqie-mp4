//! 板载 WS2812B RGB LED（新板 GPIO40）默认关断。
//!
//! Maicy 2026-12-31 真机反馈紫光太亮，要求屏蔽。WS2812B
//! 上电/厂家固件残留颜色会锁存，只拉低数据线关不掉，
//! 必须发一帧全零（GRB 0,0,0）才熄灭。用 IDF RMT bytes
//! encoder 发标准 WS2812 时序（10MHz 分辨率：bit0 高
//! 0.4µs/低 0.9µs，bit1 高 0.8µs/低 0.5µs），发完
//! 删除通道并把 GPIO40 保持输出低。设置开关暂不做：
//! 默认关就是她的要求，将来要指示灯再加。

#![cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]

use core::ptr;

use esp_idf_svc::sys;

use crate::board;
use crate::util::{check, Result};

/// RMT symbol word：duration0(15b)|level0(1b)|duration1|level1。
const fn symbol(high_ticks: u32, low_ticks: u32) -> sys::rmt_symbol_word_t {
    sys::rmt_symbol_word_t {
        val: high_ticks | (1 << 15) | (low_ticks << 16),
    }
}

/// 发全零帧熄灭 RGB LED，并保持数据线低电平。
pub fn turn_off() -> Result<()> {
    unsafe {
        let mut chan_config: sys::rmt_tx_channel_config_t = core::mem::zeroed();
        chan_config.gpio_num = board::RGB_LED;
        chan_config.clk_src = sys::soc_periph_rmt_clk_src_t_RMT_CLK_SRC_DEFAULT;
        chan_config.resolution_hz = 10_000_000;
        chan_config.mem_block_symbols = 64;
        chan_config.trans_queue_depth = 1;
        let mut channel: sys::rmt_channel_handle_t = ptr::null_mut();
        check(sys::rmt_new_tx_channel(&chan_config, &mut channel))?;

        let result = (|| -> Result<()> {
            let mut enc_config: sys::rmt_bytes_encoder_config_t = core::mem::zeroed();
            enc_config.bit0 = symbol(4, 9);
            enc_config.bit1 = symbol(8, 5);
            enc_config.flags.set_msb_first(1);
            let mut encoder: sys::rmt_encoder_handle_t = ptr::null_mut();
            check(sys::rmt_new_bytes_encoder(&enc_config, &mut encoder))?;
            let inner = (|| -> Result<()> {
                check(sys::rmt_enable(channel))?;
                // GRB 全零，两帧冗余（第二帧兼作复位间隔后重发）。
                let payload = [0u8; 3];
                let tx_config: sys::rmt_transmit_config_t = core::mem::zeroed();
                for _ in 0..2 {
                    check(sys::rmt_transmit(
                        channel,
                        encoder,
                        payload.as_ptr() as *const core::ffi::c_void,
                        payload.len(),
                        &tx_config,
                    ))?;
                    check(sys::rmt_tx_wait_all_done(channel, 100))?;
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                check(sys::rmt_disable(channel))?;
                Ok(())
            })();
            let _ = sys::rmt_del_encoder(encoder);
            inner
        })();
        let _ = sys::rmt_del_channel(channel);
        // 通道删除后引脚保持输出低，防止悬空噪声点亮。
        let _ = sys::gpio_set_level(board::RGB_LED, 0);
        let _ = sys::gpio_set_direction(board::RGB_LED, sys::gpio_mode_t_GPIO_MODE_OUTPUT);
        let _ = sys::gpio_set_level(board::RGB_LED, 0);
        result
    }
}
