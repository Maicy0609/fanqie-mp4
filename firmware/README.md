# fanqie-mp4 firmware

JC3248W535C_I_Y（ESP32-S3、3.5" 320×480 AXS15231B QSPI 电容触摸、
16MB Flash + 8MB Octal PSRAM）自制番茄小说阅读器固件骨架。

完整方案见仓库外的方案书《路线 A 完整方案：JC3248W535C + 5V
「不休眠」锂电池组》第 4 节（引脚）、第 5 节（软件设计/状态机/书签）。
本目录只含固件工程骨架：板级引脚、显示/触摸/背光/SD/NVS 书签/
睡眠状态机模块与占位主流程。排版、字库、书库、传书（TinyUSB MSC）
不在骨架范围内。

## 技术栈

- Rust `esp-idf-svc` **0.54.2**（Cargo.toml 锁定 `=0.54.2`），
  底下 ESP-IDF **v5.5.5**（组件要求 IDF ≥ 5.3）/ FreeRTOS
- 官方 C 组件 `espressif/esp_lcd_axs15231b` **v2.1.1~1**，
  经 `esp-idf-sys` 的 `extra_components` 以 `remote_component`
  引入，`bindings_header = "bindings.h"` 生成 FFI bindings
- target `xtensa-esp32s3-espidf`
- UI 精简路线：`embedded-graphics` 0.8 自绘，**不用 LVGL**；
  纯逻辑（分页/目录/数字输入法/文本处理）在 reader-core，
  固件与桌面模拟器共用绘制层

## 构建方法

前置：Xtensa esp 工具链（espup）、ldproxy、espflash。

```bash
# 1. 装工具（一次性）
cargo install espup ldproxy espflash
espup install --targets esp32s3

# 2. 每个新终端先加载 espup 写的环境（LIBCLANG_PATH 等）
source ~/export-esp.sh

# 3. 构建（在 firmware/ 目录下）
cargo build --release
# 硬件验收版：cargo build --release --features acceptance（docs/acceptance.md）
# QEMU 模拟版：cargo build --release --features qemu（docs/qemu.md，勿烧真机）

# 4. 烧录 + 串口监视（.cargo/config.toml 已配 runner 与分区表）
cargo run --release
# 或手动：
espflash flash --monitor --chip esp32s3 --flash-size 16mb \
  --partition-table partitions.csv \
  target/xtensa-esp32s3-espidf/release/fanqie-mp4-firmware
```

注意：

- 板子唯一 Type-C 口平时被电池组占用；烧录/看日志时拔掉电池组
  改插电脑，或从 P1 排针 UART0（GPIO43/44）接 USB-TTL 看日志。
- 进下载模式：按住 BOOT → 按放 RESET → 松开 BOOT。
- 首次构建会下载 ESP-IDF 与组件（`managed_components/`、
  `.embuild/`），耗时与网络有关；`components_*.lock` 是
  component manager 生成的锁文件。
- `sdkconfig` 是构建生成的，不要手改；要改配置改
  `sdkconfig.defaults` 后删掉生成的 `sdkconfig` 重新构建。

## 目录结构

```
firmware/
├── Cargo.toml            # esp-idf-svc 0.54.2 + extra_components
├── .cargo/config.toml    # target / ldproxy / build-std / runner
├── rust-toolchain.toml   # channel = "esp"
├── sdkconfig.defaults    # CPU 80-160MHz / Octal PSRAM / 16MB Flash
├── partitions.csv        # nvs 24KB / factory 8MB / assets 预留
├── build.rs              # embuild sysenv
├── bindings.h            # AXS15231B 组件 bindings 入口
└── src/
    ├── main.rs           # 启动流程 + 事件循环占位
    ├── acceptance.rs     # 硬件验收模式（--features acceptance，docs/acceptance.md）
    ├── qemu.rs           # QEMU 冒烟 stub（--features qemu，docs/qemu.md）
    ├── board.rs          # 板级引脚常量与 strapping 注意事项
    ├── display.rs        # AXS15231B QSPI 整帧刷新、PSRAM 帧缓冲
    ├── touch.rs          # I2C 0x3B 轮询 + GPIO3 INT 下降沿
    ├── backlight.rs      # LEDC GPIO1，RC_FAST_CLK + KEEP_ALIVE
    ├── storage.rs        # SDMMC 1-bit 挂载 FAT
    ├── bookmark.rs       # NVS 单个 u64 书签
    ├── power.rs          # 睡眠状态机分支 A/B
    ├── settings.rs       # NVS 设置：PIN hash/唤醒目标/冷却状态
    ├── ui.rs             # UI 布局/触摸分区/数字键盘几何常量
    └── util.rs           # esp_err_t → Result
```

## UI 与中文文本要求（Maicy 2026-12-24 定）

骨架阶段只定常量与分区（`src/ui.rs`），不实现完整 UI；
后续页面开发按以下口径验收：

- **触摸目标尺寸**：所有可点区域高度至少 **48px**，列表行高
  **56px 起**，按钮间距充足（常量 `BUTTON_GAP=12`）。
  原话：「别指望我的手指变成 fps 训练器」——宁可一屏少放
  两行，不做小按钮、不让相邻热区贴边。
- **阅读翻页热区**：左右各占屏宽 **1/3**（左上一页、右下一页），
  中间 1/3 进目录。判定在 `ui::classify_reading_tap()`。
- **目录页数字输入法**：only number——标准电话键盘
  （1 2 3 / 4 5 6 / 7 8 9 / 取消 0 退格，0 居中）+
  整宽确认栏，用于跳章；不做拼音/手写。输入状态机与
  键盘几何在 reader-core `num_input` 与模拟器共用，目录
  列表/跳章两态几何在 `ui.rs`（间距不算命中）。
- **中文特别小心**：
  - 字体子集覆盖常用汉字 + 中文标点，按语料频次核对覆盖率；
  - TXT 支持 UTF-8 / GBK 探测与转码，转码失败不崩整章；
  - 标点避头尾（`，。、；：？！）】」』` 等不行首，
    `（【「『` 等不行尾，常量表在 `ui.rs`）；
  - 全角/半角混排按实际字宽排版，不按 char 数乘字宽；
  - 缺字回退画 □ 或跳过，并计数上报，不静默吞字、不 panic。

### 页面状态机与锁屏（Maicy 定）

- **状态机**：锁屏 → 主屏 → 电子书，返回路径清晰（每页有明确
  出口，细则见 `src/ui.rs` 的 `Screen` 注释）。深睡唤醒回锁屏
  还是回阅读页做成设置项（NVS `wake_tgt`），**默认回阅读页**；
  light sleep 唤醒保持当前页。
- **锁屏页**：四位数 PIN，数字键盘输入（复用 only-number
  逻辑）；只校验 hash、只存 hash（NVS `pin_hash`），不存明文、
  不做真加密（防随手翻的锁，不是安全边界）；输错抖动/清空，
  输对进主屏；PIN 设置在设置页。
- **锁屏冷却**（模仿 iPhone）：输错 3 次起锁，冷却
  1min → 5min → 10min 封顶；冷却期键盘禁用 + 倒计时显示。
  错误计数与冷却状态打包存 NVS（`pin_lock` 单 u64），
  **重启不能绕过**。无可靠 RTC 时用累计通电时间计时
  （`pwr_secs` 周期落盘）：断电期间冷却不推进，突然断电
  最多丢一个落盘周期、冷却只变长不变短。纯逻辑在
  reader-core（注入时钟），firmware 负责 NVS 持久化与计时供给。
- **主屏**：应用方格网格，大方块每格至少 120×120 量级
  （实际 138×138，2×2）；第一格「电子书」，其余三个占位格
  （预留 2048 等，点进显示「敬请期待」）。架构留 app 注册表
  （`ui::APPS`），加 app 只加一行 + 一个页面。
- **电子书内部**：书架 / 阅读 / 目录（含数字键盘跳章）/ 设置，
  精简米白风大控件（色板常量在 `ui.rs`，上板后按面板色偏微调）。
- NVS 预留 key 一览见 `src/settings.rs` 模块头
  （`pin_hash` / `wake_tgt` / `pin_lock` / `pwr_secs`）。

## 已知坑清单

显示（`src/display.rs` 模块头有完整版）：

1. **组件默认初始化表同板黑屏**：必须经 `vendor_config.init_cmds`
   换 Guition 板级表。当前 `GUITION_INIT_CMDS` 是 TODO 空占位，
   来源待厂家 demo 提取，禁止编造/套用同类屏寄存器值；
   空表时预期黑屏。
2. **`disp_on_off` 语义反转**：传 `false` 开屏、`true` 关屏，
   组件 README 示例的 `true` 不可照抄。已封装在
   `Display::set_display_on()`。
3. QSPI 只支持整帧/整宽条带刷新，不支持脏矩形；
   `max_transfer_sz` 设 40 行（20~60 行区间），设整帧会让
   内部 SRAM 临时缓冲分配失败。
4. 组件配置宏（`AXS15231B_PANEL_BUS_QSPI_CONFIG` 等）bindgen
   翻不了，结构体在 display/touch/storage 里手填；
   `bindings_module` 故意不设，单独 module 会产生重复类型。
5. 颜色异常先查 RGB565 字节序；90°/270° 硬件旋转无效。

引脚/硬件（`src/board.rs` 模块头有完整版）：

6. GPIO45（LCD CS）是 strapping 脚，复位时必须为低，
   不要给 CS 加上拉。
7. LCD/触摸 RST 与 EN 同网，无法独立复位屏；
   **禁止 Deep Standby**（退出需 RESX 脉冲）。
8. GPIO5 电池 ADC 是假满电，固件忽略。
9. 功放 NS4168 使能拉死常开（静态约 13mA@5V），固件关不掉。
10. 触摸 SDA=4/SCL=8（原理图网名标反，以 board.rs 为准）；
    TF 卡 DAT3/CS 的 GPIO10 必须拉高，SDMMC 只能 1-bit。

睡眠（`src/power.rs` 模块头有完整版）：

11. 触摸 INT 能否唤醒睡眠未实测，状态机分 A（INT 唤醒）/
    B（定时轮询+外接按键）两支；骨架默认分支 B 且
    `SLEEP_ENABLED=false`，实测后改 `src/main.rs` 两处常量。
12. 深睡不用 BOOT 唤醒（可能进下载模式），代码里硬拒绝；
    深睡前不发 Sleep In（触摸是否还发 INT 未承诺）。
13. 唤醒后须 `rtc_gpio_deinit()` + `rtc_gpio_hold_dis()`；
    入睡前确认 INT 回高，否则立即唤醒。
14. 背光 light sleep 保持靠 LEDC 时钟源 RC_FAST_CLK +
    `LEDC_SLEEP_MODE_KEEP_ALIVE`，hal 包装不暴露这两项，
    所以 backlight 走 FFI 手填。

存储：

15. 书签单个 u64 写 NVS 并 commit、每翻页一次不节流、
    刷帧之后写；不写 TF 存书签（掉电毁 FAT）。
16. SD 挂载 `format_if_mount_failed=false` 永远不格式化用户卡。

## 未上板验证声明

**本骨架未在实机上验证。** 板子到货前以下事项全部是
「按方案书与官方文档写的代码」，不是实测结论：

- Guition 板级 init 表缺失（TODO 占位），当前预期黑屏；
- 手填 FFI 结构体字段（QSPI/触摸 IO/SDMMC/LEDC/PM 配置）
  待与构建时下载的组件/IDF 头文件逐项对表，代码里标了
  `TODO(构建后对表)` / `TODO(上板验证)`；
- 触摸 INT 接通情况、脉冲行为、睡眠唤醒能力（分支 A/B 未定）；
- RC_FAST_CLK 下背光 PWM 频率/低亮闪烁；
- IP5306 在 VIN 供电时 VOUT 长时间不断电（路线 A 命门）；
- 各状态电流与续航（方案书数字为估算）；
- Flash SPI 模式/速度、FAT 代码页等 sdkconfig TODO 项。

到货后按方案书第 7 节验收清单顺序实测，先测供电与 INT，
再决定状态机分支、填 init 表、打开睡眠。

## 来源

借用/依据的外部资料（配置结构与 API 用法，非复制代码）：

- esp-idf-sys BUILD-OPTIONS.md（extra_components 写法）：
  https://docs.rs/crate/esp-idf-sys/latest/source/BUILD-OPTIONS.md
- espressif/esp_lcd_axs15231b v2.1.1~1 组件 README（QSPI/触摸初始化）：
  https://components.espressif.com/components/espressif/esp_lcd_axs15231b/versions/2.1.1~1/readme
- rust-esp32-std-demo（.cargo/config.toml 结构）：
  https://github.com/ivmarkov/rust-esp32-std-demo
- 方案书《路线 A 完整方案》第 4、5 节（引脚与软件设计依据）

未使用任何 CC-NC 许可代码。
