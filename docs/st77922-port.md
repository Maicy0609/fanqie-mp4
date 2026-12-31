# ST77922 移植说明（board-jc4832）

> 2026-12-26。Maicy 换板：商家标题 JC4832W535 类 3.5 寸板，
> ESP32-S3 N16R8、320×480 IPS、电容触摸、ST77922（QSPI 显示 +
> 触摸集成在驱动 IC 内）、TF 卡槽。
> **板子身份强推断为 LCDWIKI/QDtech ES3C35P 同款而非 Guition
> JC4832W535**（真 JC4832 是 AXS15231B），引脚/供电核验见
> [board-jc4832w535-pins.md](board-jc4832w535-pins.md)。
> 到货必须先看 PCB 丝印 + I2C 扫描（应见 0x55 触摸 + 0x18
> ES8311）复核；若扫到 0x3B，本移植作废、按旧板走。
>
> 标注约定同引脚核验：【已证】/【强推断】/【待实测】/【查不到】。

## 1. 板级切换方式

- cargo feature `board-jc4832`（`firmware/Cargo.toml`）：
  - 关（默认）= 旧板 JC3248W535C_I_Y / AXS15231B，路径不变；
  - 开 = 新板 ST77922 显示 + 内置触摸 + SDMMC 4-bit TF +
    背光 GPIO41 + 功放使能 GPIO1 拉高关断。
- 引脚集中在 `firmware/src/board.rs` 按 feature 分两套常量，
  同名常量（LCD_CS/TOUCH_SDA/BACKLIGHT/SD_CLK…）各模块不感知
  板型；新板专有常量（TOUCH_RST/SD_D1~D3/AMP_ENABLE/RGB_LED/
  BATTERY_ADC）旧板给 -1 或旧值。引脚数值全部来自引脚核验
  文档（ES3C35P 规格书/原理图/社区实机三方一致），到货以
  丝印 + I2C 扫描 + 点屏复核为准【待实测】。
- QEMU feature 与板型正交：虚拟 RGB 面板不变，
  `qemu` 与 `board-jc4832,qemu` 都走 stub 显示/触摸。
- 编译：`cargo build --release --features board-jc4832`
  （其余门禁口径同 docs/qemu.md / DEVELOPMENT.md）。

## 2. 显示驱动接入（乐鑫官方组件）

- 组件 `espressif/esp_lcd_st77922` **v2.1.1**（components.
  espressif.com），经 esp-idf-sys `extra_components` 常驻 IDF
  构建（不能按 cargo feature 条件声明，旧板/QEMU 不调用、
  链接器 GC），bindings 走 `firmware/bindings.h` 守卫宏、
  不设 bindings_module（与 AXS15231B 同理，公共 esp_lcd 类型
  同源不重复生成）。
- QSPI 接入【已证，组件 README QSPI 示例】：
  `ST77922_PANEL_BUS_QSPI_CONFIG(sclk, d0..d3, max_transfer_sz)`
  + `ST77922_PANEL_IO_QSPI_CONFIG(cs, callback, ctx)` 两个 C
  宏 bindgen 翻不了，firmware 按宏展开逐项手填（已对表
  managed_components 头文件，见 display.rs 注释）：
  dc=-1、spi_mode=0（旧板 AXS15231B 是 mode 3，别混）、
  pclk=40MHz、lcd_cmd_bits=32（0x02<<24|cmd<<8 命令帧，
  像素 0x32<<24|0x2C<<8）、lcd_param_bits=8、quad_mode=1。
  trans_queue_depth 宏为 10、本工程取 4（同旧板坑 4 口径）。
- vendor_config：`st77922_vendor_config_t { init_cmds,
  init_cmds_size, flags.use_qspi_interface=1 }` 经
  `panel_config.vendor_config` 传入；`supports_madctl_mv`
  不开（README 明说 MV 行为跨模组/init 表不保证，90°/270°
  旋转走软件，见 §5 清单）。
- `disp_on_off` 语义：ST77922 组件为**正常语义**
  （true=开屏，README 示例与组件源码一致），与 AXS15231B
  组件的反转语义相反。display.rs `set_display_on()` 按
  feature 分别封装，调用方一律正常语义。
- reset_gpio_num=-1（LCD RST 与 EN 同网【已证】），
  panel_reset 只发软件复位 0x01；刷机后屏黑先整机断电重上。
- bits_per_pixel=16、rgb_ele_order=RGB；颜色异常先查
  RGB565 字节序：本板要**大端**【已证·2026-12-31 真机
  实拍，小端直发主题变蓝/紫、文字彩边】，固件在 flush
  推送边界 swap_bytes、帧缓冲保持小端 canonical；再查 INVON 是否在
  init 表里，再查 MADCTL。

### init 表来源与现状【已填表，待真机点屏验证】

- 乐鑫组件**默认 init 表是 532×300 面板**，本板不能用
  【已证·实机】；必须经 vendor_config.init_cmds 换厂家
  **63 条板级 init 表**（含 SLPOUT 0x11+120ms→DISPON 0x29
  收尾，INVON/RGB565）。
- 现状（2026-12-31）：63 条表已填入 display.rs
  `BOARD_INIT_CMDS`（board-jc4832），旧板仍空占位。
  数值来源：ES3C35P（HMX035CTFT-001）厂家出厂演示
  固件 init 表（app offset 0xb3ec4，63 条），经社区
  bring-up 记录转录核对（commit 95ff9588，见 display.rs
  注释链接）。厂家固件专有、社区仓库未标注许可证，
  只取寄存器事实数值自写 Rust 表，未抄代码结构；
  未使用 CC-NC 代码。收尾 CASET 0..319/RASET 0..479、
  INVON、SLPOUT+120ms、DISPON、COLMOD=0x01、
  MADCTL=0x00、TEON=1（probe_te 随后发 TEON=0，
  最终模式待实测）。
- 身份前置已满足：2026-12-31 23:06 CST Maicy 真机
  I2C 扫描 PASS（0x18+0x28+0x55，pins 文档 §9）。
  2026-12-31 真机点屏成功（方向/INVON 正确），色彩字节序
  已修（见上）；触摸曾因 TE 探测装 GPIO ISR 服务后未通知
  esp-idf-hal、touch enable_interrupt 吃 INVALID_STATE 而
  初始化失败，已修并加 INT 重开与诊断日志，待真机复测。
  RGB LED(GPIO40) 默认发全零帧关断（Maicy 反馈太亮）。

## 3. 局部刷新约束

- ST77922 draw_bitmap 发 CASET(0x2A)/RASET(0x2B) 真窗口
  （与 AXS15231B QSPI 不发 RASET、只能整宽条带完全不同）。
- **唯一硬约束：x_start 与 x_end（exclusive）都必须
  4 像素对齐**【已证，组件 README Notes】；y 无对齐要求。
  320 宽本身 4 对齐，整宽条带天然满足。
- 窗口像素数据必须连续打包：帧缓冲行 stride=320，窄窗口
  逐行拷进条带 scratch 再 draw_bitmap（display.rs
  `flush_rect`），条带行数与 max_transfer_sz 匹配
  （40 行同旧板口径，PSRAM→内部 SRAM 分块 DMA）。

## 4. 触摸协议要点（ST77922 内置，I2C 0x55）

【已证·实机，引脚核验 §1】乐鑫无 ST77922 触摸组件，
firmware touch.rs 在 board-jc4832 下自写 I2C master 驱动
（旧板仍走官方 esp_lcd_touch AXS15231B 接口）：

- SDA=GPIO38 / SCL=GPIO39（与 ES8311 0x18、I2C 扩展座
  共用总线），400kHz，7 位地址 **0x55**。
- RST=GPIO48 低有效，**必须主动脉冲**：拉低约 20ms→拉高→
  等 200~300ms 后才应答；悬空时时好时坏。touch 初始化
  先脉冲再探活（读固件版本寄存器打日志）。
- INT=GPIO47 低有效（触摸时拉低），下降沿中断计数 +
  轮询读坐标双路径，同旧板分工（INT 只作「该读了/该
  唤醒了」边沿信号，「有触摸」以 I2C 读到的点为准）。
- **16 位大端寄存器地址**：写地址后 repeated-start 再读
  （i2c_master_transmit_receive）。用 8 位地址读会误返
  info 块，不要用。
  - `0x0000` 固件版本（1B，实机 fw 03）；
  - `0x0005` maxX(2B BE) maxY(2B BE) maxTouches(1B，
    实机 320×480、5 点）；
  - `0x0010` 状态，bit3=有坐标；
  - `0x0014` 报告块：maxTouches×8B，**必须整块一次
    读完**（部分读留旧点）；每点
    `[valid:1|rsvd:1|xh:6] xl yh yl area intensity rsvd rsvd`，
    x=((b0&0x3F)<<8)|b1，y=(b2<<8)|b3，strength=intensity。
- 坐标竖屏 320×480 与显示 1:1、无需交换/镜像【已证·实机】；
  firmware 仍做 clamp 防越界，方向到货复核【待实测】。

## 5. ST77922 优点利用清单（相对 AXS15231B）

预期收益为估算（40MHz QSPI、RGB565：整帧 307200B 纯传输
约 15.4ms，与旧板同口径；功耗无本板实测值处只给量级）。

| # | 优点 | 证据 | 状态 | 预期收益（估算） |
|---|---|---|---|---|
| 1 | **真窗口局部刷新**：CASET/RASET 任意窗口（x 4 对齐），旧板 QSPI 不发 RASET 只能整宽条带 | 组件 README Notes + draw_bitmap 源码【已证】 | **已实现**：reader-core `dirty` 纯逻辑（Rect x4 对齐/合并塌缩/前后帧 diff，单测）+ firmware 双帧缓冲 diff→窗口推送（脏区≥60% 全屏自动整帧）；顶栏电量/横幅/按键反馈只刷变化区，翻页动画可分条带渐进刷 | 顶栏级小更新 ~20×320px≈0.6ms（整帧 15.4ms 的 ~4%）；按键反馈块 ~64×44px≈0.14ms；省传输即省电量与撕裂窗口 |
| 2 | **TE 同步**：TE 引出 GPIO42，TEON(0x35) 后随帧翻转，旧板 TE=GPIO38 亦引出但 init 表未定未用 | 原理图+社区实机观察电平随帧变化【已证】，极性/脉宽【待实测】 | **部分实现**：init 后发 TEON、GPIO42 双边沿计数、探测到边沿才启用「等 TE 边沿再刷」防撕裂（探测不到自动禁用不拖慢刷新）；极性待示波器/计数实测后可改单边沿 | 消除翻页撕裂；代价最坏等一帧（60Hz≈16.7ms）延迟，只对整帧/大脏区启用 |
| 3 | **触摸集成 + INT 唤醒**：触摸在驱动 IC 内、INT47 低有效；旧板 INT3 同为 strapping 脚且接通待实测 | 引脚核验【已证】；SLPIN 后触摸应答【查不到/待实测】 | **部分实现**：I2C 协议驱动 + RST 脉冲 + INT 下降沿计数落地；light sleep GPIO 唤醒可用（任意 GPIO）；**deep sleep EXT1 唤醒不可用**——GPIO47 不是 RTC GPIO（0~21），power 已加守卫拒绝，deep 唤醒只能 BOOT/定时 | light sleep 触摸唤醒成立则待机可进 light sleep（mA 级→亚 mA 级量级，待实测）；熄屏触摸唤醒取决于 SLPIN 后触摸是否应答【待实测】 |
| 4 | **显示休眠 SLPIN(0x10)/SLPOUT(0x11)**：停 DC/DC+振荡+面板驱动，GRAM 保持、唤醒不用重画；DISPOFF(0x28) 快速熄屏 | datasheet【已证】；SLPOUT 路径厂家 init 实机可用【已证】；SLPIN 电流降幅 datasheet TBD【待实测】 | **部分实现**：`Display::set_sleep()`（esp_lcd_panel_disp_sleep）+ set_display_on 已接，睡眠状态机默认关、与 light sleep 的配合时序待实测后接 main | 熄屏待机省面板驱动电流（量级待实测，背光 79~120mA 规格两说、关背光本身是大头）；GRAM 保持使唤醒免整帧重刷（省 15.4ms+闪烁） |
| 5 | **Partial mode** PTLON(0x12)+Partial Area(0x30)：只扫描局部区域，功耗低一档 | datasheet【已证】；本板无实机启用记录【查不到】 | **计划**：实验 API 预留（raw 命令），未实测前不进续航承诺；与脏区刷新配合做「只亮顶栏时钟/电量」类待机屏 | 待机屏面板功耗再降一档（量级待实测） |
| 6 | **Idle mode** IDMON(0x39)：8 色低功耗显示 | datasheet【已证】；本板无实机记录【待实测】 | **计划**：实验 API 预留；阅读器黑白文字契合，色偏/电流实测后再定是否做「省电阅读模式」 | 面板驱动功耗下降（量级待实测） |
| 7 | **DCS 亮度 WRDISBV(0x51)/WRCTRLD(0x53)** | datasheet 写明只驱动 LEDPWM 脚控外部 LED 驱动【已证】；本板背光回路无此线【已证】 | **不适用**：预计无效【强推断】，亮度一律 GPIO41 LEDC PWM（高有效、BSS138 切阴极）；CABC(0x55) 同理不指望 | — |
| 8 | **色深切换** COLMOD(0x3A) RGB565/666/444 | 组件 bits_per_pixel 16/18/24【已证】；444 本板【待实测】 | **计划/暂不做**：帧缓冲/主题/字形灰度全按 RGB565，444 省 25% 传输（整帧 ~11.5ms）但颜色量化+转换成本不划算，脏区刷新已把小更新传输压到零头 | 理论整帧省 ~3.9ms，不做 |
| 9 | **硬件垂直滚动** VSCRDEF(0x33)/VSCSAD(0x37) | datasheet【已证】；本板无实机记录【待实测】 | **计划**：翻页动画/列表滚动实验项；与脏区条带刷新的收益对比实测后决定 | 滚动动画免整帧重绘（估算省大半传输） |
| 10 | **Deep Standby DTSB(0x4F)** | datasheet：退出只能 RESX 脉冲【已证】；本板 RESX=EN 同网【已证】 | **禁止**：任何路径不发 0x4F（进了只能整机复位，同旧板坑） | — |
| 11 | **MADCTL MV 轴交换**（90°/270° 硬件旋转） | 组件 README：规格描述不一致、跨模组不保证，默认 swap_xy 返回 NOT_SUPPORTED【已证】 | **不启用**：supports_madctl_mv 保持 0，旋转走软件 0°/180°（同旧板）；实机验证 MV 可用后再议 | — |
| 12 | 板级红利（非 ST77922 本身）：TF **SDMMC 4-bit**（旧板只能 1-bit）、功放 GPIO1 **可关断**（旧板常开 ~13mA）、电池 ADC GPIO8 **真电压**（旧板假满电）、无 IP5306 小电流关断命门、Type-C CC 下拉 | 引脚核验【已证】 | **已实现**：storage 按 feature 切 4-bit（CLK5/CMD4/D0~D3=6/7/2/3）；main 启动拉高 GPIO1 关功放；ADC 只留常量未接电量模型【计划：2:1 分压、3.5V 当电量空、充电时读数偏高】 | TF 读速理论 ~4×（20MHz 4-bit≈10MB/s 量级）；待机省功放静态 ~4~7mA；电量可真测 |

## 6. 待实测清单（到货顺序）

1. ~~丝印 + I2C 扫描定身份~~ 已完成 PASS（2026-12-31，pins §9）。
2. 量电池座极性、扩展座 VCC、CC 对地电阻（引脚核验 §6）。
3. 厂家 63 条 init 表已填 → 真机点屏（颜色/INVON/方向/字节序）、
   触摸坐标 1:1、TF 4-bit 读写、背光 PWM 极性/频率。
4. TE 极性/脉宽/帧率对应（GPIO42 计数或示波器）→ 定
   单边沿等待与超时。
5. SLPIN 进出 + 电流降幅；SLPIN 后触摸是否应答/INT 能否
   唤醒 light sleep（熄屏触摸唤醒成立与否）。
6. Partial/Idle/VSCR 实验项逐个实测再决定启用。
7. 电池直连睡眠电流、USB 插拔切换不复位、充电电流/
   饱和电压、3.5V 附近 3.3V 轨跌落点、低电关机阈值。
8. 背光电流 79 vs 120mA 两说实测，续航估算按大值。

## 7. 来源与许可证

- 乐鑫官方组件 esp_lcd_st77922 v2.1.1（Apache-2.0，乐鑫
  组件惯例；README QSPI 接入/x4 对齐/MADCTL MV 说明）：
  https://components.espressif.com/components/espressif/esp_lcd_st77922/versions/2.1.1/readme
- ST77922 datasheet Preliminarily 0.1（Sitronix，乐鑫镜像，
  专有文档只取事实）：https://dl.espressif.com/AE/esp-iot-solution/ST77922_SPEC_V0.1.pdf
- 引脚/供电/触摸协议事实：docs/board-jc4832w535-pins.md
  （其 §5 来源 S1~S16 与许可证口径：厂家文档专有只取
  事实、社区仓库未标注许可证只取事实不抄代码、
  CC BY 4.0 数据集注明出处；未使用 CC-NC 代码）。
- 本移植代码全部自写；借用的是组件 API 与配置结构
  （宏展开字段值对表组件头文件），init 表数值待厂家
  资料提取时逐条注明出处。
