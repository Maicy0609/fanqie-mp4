//! 小工具：esp_err_t → Result 的统一转换。

use esp_idf_svc::sys::{self, EspError};

pub type Result<T> = core::result::Result<T, EspError>;

/// ESP-IDF C API 几乎都返回 esp_err_t（0=ESP_OK）。
/// 所有 FFI 调用都过这里，不要在各模块散写 `if ret != 0`。
pub fn check(ret: sys::esp_err_t) -> Result<()> {
    EspError::convert(ret)
}
