//! 小工具：esp_err_t → Result 的统一转换。

use esp_idf_svc::sys::{self, EspError};

pub type Result<T> = core::result::Result<T, EspError>;

/// ESP-IDF C API 几乎都返回 esp_err_t（0=ESP_OK）。
/// 所有 FFI 调用都过这里，不要在各模块散写 `if ret != 0`。
/// 注意：`EspError::from(code)` 返回 Option（ESP_OK 时为 None），
/// 构造已知非零的常量错误码要用 `EspError::from_infallible::<{ code }>()`。
pub fn check(ret: sys::esp_err_t) -> Result<()> {
    EspError::convert(ret)
}

/// FreeRTOS 阻塞延迟（毫秒），最少阻塞 1 tick。
///
/// 禁止用 `std::thread::sleep` 做 tick 以下的短睡：
/// ESP-IDF 的 usleep 对小于一个 tick 的时长走忙等
/// （默认 tick 100Hz = 10ms，sleep(2~4ms) 全程占 CPU
/// 不让出），采样线程+主循环双忙等饿死 IDLE0，
/// task_wdt 每 5 秒报警（2027-01-01 真机）。
/// vTaskDelay 保证任务进阻塞态、IDLE 能跑并喂狗；
/// tick 100Hz 时 4ms 请求实际睡 1 tick≈10ms，
/// sdkconfig 改 FREERTOS_HZ=1000 后按 4ms 睡。
pub fn freertos_delay_ms(ms: u32) {
    let ticks = (ms * sys::configTICK_RATE_HZ / 1000).max(1);
    // SAFETY: vTaskDelay 对当前任务阻塞 ticks 个 tick，
    // 无指针参数，任意任务上下文可调（非 ISR）。
    unsafe { sys::vTaskDelay(ticks) }
}
