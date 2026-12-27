# fanqie-mp4 firmware

JC3248W535C_I_Y（ESP32-S3、3.5" 320×480 AXS15231B QSPI 电容触摸、
16MB Flash + 8MB Octal PSRAM）自制番茄小说阅读器固件。

供电为**全插接薄版**：主板 JST 电池座空置，带 PCM + JST 插头的
成品扁聚合物电芯（约 3000mAh）贴主板背面，充放电一体板与电芯
并排不叠层，输出经 JST 线接主板 P1 的 VIN/GND、裸线端压螺丝
端子；全程插接 + 螺丝端子、零焊接。主板 Type-C 口因此空闲，
烧程序/看日志/传书直接插电脑；充电走充放电板 USB-C 口。
硬件口径（引脚、供电链、CC 无 Rd 基线、无 VBUS 感测、充电
指示灯硬要求）见 [`../docs/hardware.md`](../docs/hardware.md)，
到货验收 11 项（0~10）见 [`../docs/acceptance.md`](../docs/acceptance.md)。

固件功能已基本成型（**未上真机验证、硬件未购**）：锁屏 PIN →
主屏 2×2 应用网格 → 电子书（书架/阅读/目录跳章/设置），
Wi-Fi 手动扫描连接、拼音搜索找书、经自托管
fanqie-api-collection 同步书架与一键下载章节（每本单次最多
100 章、可强制下载全部）、本地 TF 章节离线阅读、字号三档、
深色模式、电量估计。验证层级：host 单测、QEMU 模拟、
与自托管服务的只读联调（host 工具）；真机显示/触摸/TF/Wi-Fi
均未验证，厂家 init 表未提取、刷入预期黑屏（见文末）。

## 技术栈

- Rust `esp-idf-svc` **0.54.2**（Cargo.toml 锁定 `=0.54.2`），
  底下 ESP-IDF **v5.4.3**（`esp_idf_version = "tag:v5.4.3"`，
  与 `.cargo/config.toml` 的 `ESP_IDF_VERSION` 一致；组件要求
  IDF ≥ 5.3，原钉 v5.5.5 与 esp-idf-sys 0.39.0 的 libc 检查
  不兼容而降版，见 Cargo.toml 注释）/ FreeRTOS
- 官方 C 组件 `espressif/esp_lcd_axs15231b` **v2.1.1~1**，
  经 `esp-idf-sys` 的 `extra_components` 以 `remote_component`
  引入，`bindings_header = "bindings.h"` 生成 FFI bindings；
  QEMU 虚拟面板组件 `espressif/esp_lcd_qemu_rgb` 同路引入
- target `xtensa-esp32s3-espidf`
- UI 精简路线：`embedded-graphics` 0.8 自绘，**不用 LVGL**；
  纯逻辑（排版分页/目录/数字与英文键盘/拼音/状态机/电量估计）
  在 `crates/reader-core`，同步纯逻辑在 `crates/sync-client`，
  固件与桌面模拟器共用
- 字体子集：Noto Sans CJK SC（OFL），GB2312+ASCII+全角共
  7552 字；TF 卡 `font/` 放 16/20/24px 4bpp 三档，
  固件内置 16px/1bpp 兜底（`assets/font16-1bpp.bin`），
  见 [`../docs/font-subset.md`](../docs/font-subset.md)

## 构建方法

前置：Xtensa esp 工具链（espup）、ldproxy、espflash。
本机 Windows 固定布局（`E:\m` + `G:\envs`）与完整刷写流程
见 [`../docs/flashing.md`](../docs/flashing.md)。

```bash
# 1. 装工具（一次性）
cargo install espup ldproxy espflash
espup install --targets esp32s3

# 2. 每个新终端先加载 espup 写的环境（LIBCLANG_PATH 等）
source ~/export-esp.sh

# 3. 构建（在 firmware/ 目录下）
cargo build --release --locked
# 硬件验收版：cargo build --release --locked --features acceptance（docs/acceptance.md）
# QEMU 模拟版：cargo build --release --locked --features qemu（docs/qemu.md，勿烧真机）
# 新板 ST77922 版：cargo build --release --locked --features board-jc4832（docs/st77922-port.md；init 表未填前预期点不亮）

# 4. 烧录 + 串口监视（.cargo/config.toml 已配 runner 与分区表）
cargo run --release
# 或手动：
espflash flash --monitor --chip esp32s3 --flash-size 16mb \
  --partition-table partitions.csv \
  target/xtensa-esp32s3-espidf/release/fanqie-mp4-firmware
```

注意：

- 供电走 P1 VIN/GND，板子 Type-C 口空闲；烧录/看日志直接
  插电脑（刷机前先拔充放电板接 P1 的供电线，避免两个 5V
  源并联）。主板 CC 无 Rd 是基线口径（新批次疑似已加、
  待测），C-to-C 不枚举时换电脑 USB-A 口 + A-to-C 线。
  运行日志也可从 P1 排针 UART0（GPIO43/44）接 USB-TTL 看。
- 进下载模式：按住 BOOT → 按放 RESET → 松开 BOOT。
- `--partition-table partitions.csv` 必须带（自定义分区表
  不在 sdkconfig 里声明，原因见 flashing.md）。
- 首次构建会下载 ESP-IDF 与组件（`managed_components/`、
  `.embuild/`），耗时与网络有关；`components_*.lock` 是
  component manager 生成的锁文件。
- `sdkconfig` 是构建生成的，不要手改；要改配置改
  `sdkconfig.defaults` 后删掉生成的 `sdkconfig` 重新构建。

## 目录结构

```
firmware/
├── Cargo.toml            # esp-idf-svc 0.54.2 + extra_components（IDF v5.4.3）
├── .cargo/config.toml    # target / ldproxy / build-std / runner / ESP_IDF_VERSION
├── rust-toolchain.toml   # channel = "esp"
├── sdkconfig.defaults    # CPU 80-160MHz / Octal PSRAM / 16MB Flash
├── partitions.csv        # nvs 24KB / factory 8MB / assets 预留
├── build.rs              # embuild sysenv
├── bindings.h            # AXS15231B / QEMU RGB 组件 bindings 入口
├── assets/               # 内置 16px/1bpp 兜底字库 + OFL 许可证
├── vendor/               # esp-idf-sys 原样副本（仅删 flock 一行检查，见 Cargo.toml）
└── src/
    ├── main.rs           # 启动流程 + 事件循环 + 各屏分发
    ├── acceptance.rs     # 硬件验收模式（--features acceptance，docs/acceptance.md）
    ├── qemu.rs           # QEMU 冒烟 stub（--features qemu，docs/qemu.md）
    ├── board.rs          # 板级引脚常量与 strapping 注意事项
    ├── display.rs        # AXS15231B QSPI 整帧刷新、PSRAM 帧缓冲、各屏绘制
    ├── touch.rs          # I2C 0x3B 轮询 + GPIO3 INT 下降沿
    ├── backlight.rs      # LEDC GPIO1，RC_FAST_CLK + KEEP_ALIVE
    ├── storage.rs        # SDMMC 1-bit 挂载 FAT
    ├── font.rs           # TF 三档字库读入 PSRAM + 内置 16px 兜底
    ├── wifi.rs           # Wi-Fi 手动扫描/连接/凭据存 NVS（不自动开射频）
    ├── sync.rs           # 同步执行层：阻塞 HTTP + 书架落盘/一键更新/搜索
    ├── bookmark.rs       # NVS 单个 u64 书签（书/章/字偏移）
    ├── power.rs          # 睡眠状态机分支 A/B
    ├── settings.rs       # NVS 设置：PIN hash/唤醒目标/冷却/字号/深色/电量校准
    ├── ui.rs             # UI 布局/触摸分区/键盘与各屏几何常量
    └── util.rs           # esp_err_t → Result
```

## UI 与中文文本要求（现行口径，细则见 docs/ui.md）

按真机物理尺寸定（屏可视区约 73.4×49mm，1px ≈ 0.153mm；
旧大控件口径已作废）：

- **触摸目标尺寸**：可点区域高 **40~46px**（≈6.1~7.0mm，
  按钮 40px），列表行高 **40px**（双行书架行 44px），
  数字键 **64×44px**，底栏导航 44px，主屏磁贴
  **140×140px**（2×2、边距 14px、间距 12px）。拼音/英文键盘总高
  ≤ 半屏 240px（候选栏 36px + 键盘 192px + 间隙/边距）。
- **阅读翻页热区**：左右各占屏宽 **1/3**（左上一页、右下一页），
  中间 1/3 进目录。判定在 `ui::classify_reading_tap()`。
  正文 16px 档 18 字/行×19 行/页，20/24px 档相应减少。
- **目录两态**：列表态 7 行/页（行高 40px、当前章高亮、
  点行跳章）+ 跳章态标准电话键盘（1 2 3 / 4 5 6 /
  7 8 9 / 取消 0 退格，0 居中）+ 整宽确认栏，只列本地
  已下载章节。拼音搜索（全拼/前缀/简拼首字母、单字上屏、
  无词库不做联想）与英文全键盘共用半屏几何。
- **中文特别小心**：
  - 字体子集 7552 字（GB2312+ASCII+全角）零缺字，
    TF 三档 4bpp + 内置 16px/1bpp 兜底；
  - TXT 支持 UTF-8 / GBK 探测与转码，转码失败不崩整章；
  - 标点避头尾（`，。、；：？！）】」』` 等不行首，
    `（【「『` 等不行尾）；
  - 全角/半角混排按实际字宽排版，不按 char 数乘字宽；
  - 缺字回退画 □ 并计数上报，不静默吞字、不 panic。

### 页面状态机与锁屏

- **状态机**：锁屏 → 主屏 → 电子书（书架/阅读/目录/设置），
  返回路径清晰。深睡唤醒回锁屏还是回阅读页做成设置项
  （NVS `wake_tgt`），**默认回阅读页**；light sleep
  唤醒保持当前页。
- **锁屏页**：四位数 PIN，标准电话键盘输入；默认无 PIN
  整屏跳过，设置后启用。只存 hash 不存明文——实现是固定
  域分隔串 + PIN 数字的 FNV-1a/64（**无随机 salt**，
  reader-core `pin`），不做真加密（防随手翻的锁，
  不是安全边界）；输错抖动/清空，输对进主屏；
  PIN 设置/更改/关闭在设置页。
- **锁屏冷却**（模仿 iPhone）：输错 3 次起锁，冷却
  1min → 5min → 10min 封顶；冷却期键盘禁用 + 倒计时显示。
  错误计数与冷却状态打包存 NVS，**重启不能绕过**。
  无可靠 RTC，用累计通电时间计时：断电期间冷却不推进。
- **主屏**：2×2 应用磁贴网格，每格 **140×140px**、边距
  14px、间距 12px；第一格「电子书」，其余三个占位格（点进显示
  「敬请期待」）。架构留 app 注册表（reader-core `nav::APPS`），
  加 app 只加一行 + 一个页面。
- **电量估计**：无电量计、主板无 VBUS 感测，GPIO5 ADC
  读假满电必须忽略；看充放电板充电指示灯判充满（选购
  硬要求），设置页「充满重置电量」校准后按状态时长
  累计放电量估算，顶栏显示「电量估 N%」（未校准占位）。
- NVS key 一览见 `src/settings.rs` 模块头。

## 已知坑清单

显示（`src/display.rs` 模块头有完整版）：

1. **组件默认初始化表同板黑屏**：必须经 `vendor_config.init_cmds`
   换 Guition 板级表。当前 `GUITION_INIT_CMDS` 是 TODO 空占位，
   来源待厂家 demo 提取，禁止编造/套用同类屏寄存器值；
   空表时预期黑屏，不要误判刷坏。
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

引脚/硬件（`src/board.rs` 模块头与 docs/hardware.md 有完整版）：

6. GPIO45（LCD CS）是 strapping 脚，复位时必须为低，
   不要给 CS 加上拉。
7. LCD/触摸 RST 与 EN 同网，无法独立复位屏；
   **禁止 Deep Standby**（退出需 RESX 脉冲）。
8. GPIO5 电池 ADC 是假满电，固件忽略（验收模式打印原始值
   是唯一例外，绝不换算电量）。
9. 功放 NS4168 使能拉死常开（静态约 13mA@5V），固件关不掉。
10. 触摸 SDA=4/SCL=8（原理图网名标反，以 board.rs 为准）；
    TF 卡 DAT3/CS 的 GPIO10 必须拉高，SDMMC 只能 1-bit。
11. 主板 Type-C 的 CC 无 Rd（基线口径，新批次疑似已加待测）：
    PD 头/部分电脑 C 口可能不给电，刷机优先 USB-A + A-to-C；
    主板无 VBUS 感测，固件感知不到 USB 插入/充电。

睡眠（`src/power.rs` 模块头有完整版）：

12. 触摸 INT 能否唤醒睡眠未实测，状态机分 A（INT 唤醒）/
    B（定时轮询+外接按键）两支；当前默认分支 B 且
    `SLEEP_ENABLED=false`，实测后改 `src/main.rs` 两处常量。
13. 深睡不用 BOOT 唤醒（可能进下载模式），代码里硬拒绝；
    深睡前不发 Sleep In（触摸是否还发 INT 未承诺）。
14. 唤醒后须 `rtc_gpio_deinit()` + `rtc_gpio_hold_dis()`；
    入睡前确认 INT 回高，否则立即唤醒。
15. 背光 light sleep 保持靠 LEDC 时钟源 RC_FAST_CLK +
    `LEDC_SLEEP_MODE_KEEP_ALIVE`，hal 包装不暴露这两项，
    所以 backlight 走 FFI 手填。

存储与同步：

16. 书签单个 u64 写 NVS 并 commit、每翻页一次不节流、
    刷帧之后写；不写 TF 存书签（掉电毁 FAT）。
17. SD 挂载 `format_if_mount_failed=false` 永远不格式化用户卡。
18. 同步只手动触发、不自动联网；进度只读不做写回，远端
    进度闭环未接（采用进度只进 RAM 缓存、不落书签），
    见 [`../docs/sync-protocol.md`](../docs/sync-protocol.md)。

## 未上板验证声明

**本固件未在实机上验证，硬件尚未购买。** 以下事项全部是
「按方案书与官方文档写的代码 + host/QEMU/只读联调」，
不是实测结论：

- Guition 板级 init 表缺失（TODO 占位），当前刷入预期黑屏；
- 手填 FFI 结构体字段（QSPI/触摸 IO/SDMMC/LEDC/PM 配置）
  待上板逐项对表，代码里标了 `TODO(上板验证)`；
- 触摸 INT 接通情况、脉冲行为、睡眠唤醒能力（分支 A/B 未定）；
- RC_FAST_CLK 下背光 PWM 频率/低亮闪烁；
- IP5306 在 VIN 供电时 VOUT 长时间不断电（全插接薄版命门，
  验收第 1 项）、充放电板小电流不断电（第 4 项）；
- 各状态电流与续航（方案书数字为估算）；
- TF 实卡读写、Wi-Fi 实连、真机同步下载；
- Flash SPI 模式/速度、FAT 代码页等 sdkconfig TODO 项。

到货后按 [`../docs/acceptance.md`](../docs/acceptance.md)
11 项顺序实测（验收固件 `--features acceptance`），
先测供电与 INT，再决定状态机分支、填 init 表、打开睡眠。

## 来源

借用/依据的外部资料（配置结构与 API 用法，非复制代码）：

- esp-idf-sys BUILD-OPTIONS.md（extra_components 写法）：
  https://docs.rs/crate/esp-idf-sys/latest/source/BUILD-OPTIONS.md
- espressif/esp_lcd_axs15231b v2.1.1~1 组件 README（QSPI/触摸初始化）：
  https://components.espressif.com/components/espressif/esp_lcd_axs15231b/versions/2.1.1~1/readme
- rust-esp32-std-demo（.cargo/config.toml 结构）：
  https://github.com/ivmarkov/rust-esp32-std-demo
- 方案书《路线 A 完整方案：JC3248W535C + 全插接薄版供电》
  （作者本地，摘要见 `../docs/hardware.md`）

未使用任何 CC-NC 许可代码。
