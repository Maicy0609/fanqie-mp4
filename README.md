# fanqie-mp4

基于 JC3248W535C_I_Y（ESP32-S3）的自制**番茄小说阅读器**，做成 MP4 大小的
手持形态：3.5 寸彩屏、触摸翻页、TF 卡存书，Wi-Fi 从自托管服务同步书架与
阅读进度。固件用 Rust（esp-idf-svc）自绘界面，不用 LVGL。

> **状态：固件功能已基本成型，未上真机验证、硬件未购。**目前验证到
> host 单测、QEMU 模拟与自托管服务的只读联调（见下）；供电路线与触摸
> INT 等关键假设要等硬件到货后按 [docs/acceptance.md](docs/acceptance.md)
> 逐项实测，在此之前不要把任何续航/可用性数字当承诺。硬件方案为
> **全插接薄版**（全程插接 + 螺丝端子、零焊接，目标厚度 <20mm），
> 见 [docs/hardware.md](docs/hardware.md)。

## 现在支持什么功能

以下均为代码已实现、**未上真机验证**（验证层级：host 单测 / QEMU
模拟 / 与自托管 fanqie-api-collection 的只读联调）：

- **番茄小说搜索**：经自托管服务搜索小说（只取小说 tab），拼音输入法
  单字上屏（全拼/前缀/简拼首字母，无词库），结果可加入本地书架。
- **本地书架**：书架索引与已下载章节存 TF 卡，离线可读，不依赖网络。
- **同步更新**：一键更新每本单次最多下载 100 章，可选「强制下载全部」
  不受上限；本地章节读完且远端还有时弹读完提醒（再下 100 章 /
  强制下载全部 / 返回书架 / 继续停留），不自动联网下载。
- **本地阅读**：已下载章节分页阅读、左右热区翻页、跨章续读，书签
  （书/章/字偏移）存 NVS、重启恢复。
- **锁屏与主屏**：四位 PIN 锁屏（默认无 PIN 跳过、只存 hash、输错
  冷却），主屏 2×2 应用网格（电子书可用、其余占位）。
- **深色模式**：浅色/深色主题全屏适配，设置开关持久化。
- **Wi-Fi**：手动扫描（不自动开射频、单次有时长上限、可取消）、
  选 SSID、英文键盘输密码连接，凭据连接成功后存 NVS。
- **QEMU 模拟**：Espressif QEMU 跑真固件冒烟（虚拟 320×480 面板、
  串口注入触摸），见 [docs/qemu.md](docs/qemu.md)；另有电脑模拟器
  `sim/`。
- **开发中（未合入 master）**：正文字号调节入口（字库已有 16/20/24px
  三档、设置字段与排版已就绪）、电量估计（现顶栏为「电量 --%」占位）。

## 硬件

| 项 | 规格 |
|---|---|
| 主板 | JC3248W535C_I_Y：ESP32-S3，16MB Flash + 8MB Octal PSRAM |
| 屏幕 | 3.5" 320×480 IPS，AXS15231B QSPI，电容触摸（I²C 0x3B，INT=GPIO3 待实测） |
| 存储 | TF 卡（SDMMC 1-bit：CLK=12、CMD=11、D0=13） |
| 供电 | 路线 A，见下 |
| 整机 | 约 95×62×30~34mm、135~150g【估算】；BOM 约 131~139 元 |

引脚表、strapping 注意事项、功耗预算见 [docs/hardware.md](docs/hardware.md)。

### 供电路线 A（摘要）

板载 IP5306 有轻载关机（负载 <45mA 持续 32s 就断电），接 JST 电池时
阅读器一睡觉就被断电。因此：**JST 电池座空置，改用 5V「不休眠」锂电池组
（标称 3000mAh、USB-A 输出、5.1V 档）从 Type-C 口供电。**供电链为
VBUS → D1 → 板内 5V 网 → IP5306 VIN → IP5306 VOUT → 3.3V buck（U3，
开关降压非 LDO）→ ESP32/屏幕/触摸，功放 NS4168 由 VOUT 直供、使能拉死
常开（静态约 13mA@5V，固件关不掉）。

**IP5306 在链路中间**是这条路线的命门：它在 VIN 有电时是否保持 VOUT
常开，datasheet 没有原文保证，是到货**第一验收项**（真实睡眠电流下
连续供电数小时不断电）。GPIO5 电量 ADC 在 JST 空置时读假满电，固件忽略。

续航估算【估算，待实测】：连续看书（背光 5%、CPU 降频不睡觉、含功放
静态）约 **20~29 小时**；翻页间隙 light sleep 优化后约 **42~53 小时**。

## 与 fanqie-api-collection 的关系

网络同步走作者自托管的
[Maicy0609/fanqie-api-collection](https://github.com/Maicy0609/fanqie-api-collection)
（Rust HTTP 服务，跑在自己的设备上，持有番茄账号 Cookie）。
本设备只做客户端：连 Wi-Fi 后向该服务同步书架、拉取章节与阅读进度
（进度只读，不做进度写回），
设备端不保存番茄账号凭证。**具体 API 待对接**——接口面（书架/章节/进度）
以 fanqie-api-collection 的实际路由为准，联调时再定本文档的同步协议小节；
离线阅读（TF 卡上的 TXT）不依赖网络。

## 目录结构

```
fanqie-mp4/
├── firmware/            # ESP32-S3 固件（esp-idf-svc，自绘界面）——搭建中
├── crates/
│   └── reader-core/     # 平台无关核心：中文排版分页、TXT 章节识别、书签、状态机
├── sim/                 # 电脑模拟器：320×480 帧缓冲，离屏 PNG / 窗口模式
│   └── tools/           # 字体子集工具骨架（font_subset.py）
└── docs/
    ├── hardware.md      # 引脚表、strapping、供电链（方案书摘要）
    ├── acceptance.md    # 到货验收清单（10 项，顺序即优先级）
    ├── font-subset.md   # 中文字体子集方案与体积预算
    ├── ui.md            # UI 规范：六屏状态流转、控件尺寸、锁屏 PIN/冷却、数字输入法
    └── ui-preview.html  # 六屏 UI 实现对照稿（320×480，浏览器直接打开）
```

## 构建

### 模拟器（现在就能跑）

需要 Rust 工具链（stable 即可）和一份系统 CJK 字体
（自动探测 Noto Sans CJK / 文泉驿等；找不到时用占位方块渲染并明确警告，
也可用 `--font <path>` 指定）。

```sh
cd sim
cargo run                      # 离屏渲染阅读屏第 1 页 -> sim-page.png（无显示环境可用）
cargo run -- --page 2 --png page2.png
cargo run -- --screen catalog  # 目录跳章屏（数字键盘）-> sim-catalog.png
cargo run -- --screen lock     # 锁屏（四位 PIN 键盘）-> sim-lock.png
cargo run -- --screen lock --locked-cooldown  # 锁屏冷却态（键盘置灰+倒计时）-> sim-lock-cooldown.png
cargo run -- --screen home     # 主屏（2×2 应用方格）-> sim-home.png
cargo run --features window -- --window   # 窗口模式：←/→/空格/左右 1/3 点击翻页，Esc 退出
```

UI 口径（[docs/ui.md](docs/ui.md) + [docs/ui-preview.html](docs/ui-preview.html)
六屏对照稿）：锁屏 → 主屏 → 电子书（书架/阅读/目录/设置）。锁屏为四位
PIN（默认无密码自动跳过、只存加盐 hash 不做真加密；输错抖动清空，
连续错 3 次起冷却 1→5→10 分钟封顶、键盘置灰倒计时、重启不能绕过）；
主屏 2×2 应用方格 104×104px，第一格电子书、其余占位格点进「敬请期待」；
深睡唤醒目标可设置（默认回阅读页 / 回锁屏）。320×480 米白底 `#f7f3ea`、
顶栏状态 + 电子书内底栏导航；阅读正文 16px 约 19 字×21 行；所有可点
区域高 40~46px（≈6~7mm）、列表行高 40px、数字键 64×44px；翻页热区左右各占屏宽
1/3；目录跳章与锁屏共用简易数字输入法键盘几何（only number）。

模拟器目前用占位排版（贪心折行，无避头尾规则）渲染占位文本；
接 `crates/reader-core` 的分页与数字输入 API 是已标注的 TODO。

### 固件（搭建中，流程预案）

```sh
# 1. 装 Xtensa 工具链（espup）与 ldproxy、espflash
cargo install espup ldproxy espflash
espup install
. ~/export-esp.sh
# 2. 构建（目标 xtensa-esp32s3-espidf，ESP-IDF ≥5.3）
cd firmware
cargo build --release
espflash flash --monitor target/xtensa-esp32s3-espidf/release/<bin>
```

固件路线：esp-idf-svc 0.54.2 + 官方 `espressif/esp_lcd_axs15231b` 组件
（经 esp-idf-sys `extra_components` 引入，初始化表须换 Guition 板级寄存器表，
组件默认表同板实测黑屏）。细节与坑见方案书第 5 节（作者本地文档）。

## 验收清单（摘要）

硬件到货后按顺序测，完整版见 [docs/acceptance.md](docs/acceptance.md)：

1. IP5306 在 VIN 供电时 VOUT 长时间不断电（路线 A 命门）
2. 供电链压降与批次差异（CC 下拉 / D1 是否已改版）
3. 触摸 INT 是否真接通、能否唤醒睡眠（决定状态机分支 A/B）
4. 电池组不休眠验证（睡眠电流两档各 ≥2 小时）
5. 各状态电流实测 → 重算续航；6. 电池组满放 Wh
7. KEY 误触；8. 书签掉电；9. 充电/边充边放；10. 上电峰值

## 许可证

GPL-3.0，见 [LICENSE](LICENSE)。
