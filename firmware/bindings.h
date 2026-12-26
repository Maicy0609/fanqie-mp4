/* esp-idf-sys extra_components 的 bindings 入口（见 Cargo.toml）。
 *
 * 守卫宏名规则：组件名 espressif/esp_lcd_axs15231b 的 '/' 换成 '__'、
 * 全大写，前缀 ESP_IDF_COMP_、后缀 _ENABLED。
 * 来源：esp-idf-sys BUILD-OPTIONS.md「Remote components」示例
 * https://docs.rs/crate/esp-idf-sys/latest/source/BUILD-OPTIONS.md
 *
 * 不设 bindings_module：这些声明并入 esp-idf-sys 根 bindings，
 * esp_lcd_panel_handle_t 等公共类型与 IDF 自带 bindings 是同一份，
 * 不会重复生成（方案书 §5.1）。
 */
#if defined(ESP_IDF_COMP_ESPRESSIF__ESP_LCD_AXS15231B_ENABLED)

#include "esp_lcd_axs15231b.h"

#endif

#if defined(ESP_IDF_COMP_ESPRESSIF__ESP_LCD_QEMU_RGB_ENABLED)

#include "esp_lcd_qemu_rgb.h"

#endif

#if defined(ESP_IDF_COMP_ESPRESSIF__ESP_LCD_ST77922_ENABLED)

#include "esp_lcd_st77922.h"

#endif
