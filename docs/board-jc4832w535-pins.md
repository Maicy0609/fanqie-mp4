# 新板引脚与供电拓扑核验（JC4832W535 类 / 实为 ES3C35P 同款）

> 核验日期 2026-12-26；2026-12-31 追加 Maicy 实拍照片核验（§8）与真机 I2C 扫描实测（§9）。只核验 + 记录，不含固件改动。
> 标注约定：**【已证】**原理图/厂家规格书与实机多源一致；
> **【强推断】**机理与多项旁证成立但无原文或未经本机实测；
> **【待实测】**到货必须验；**【查不到】**公开资料未找到，不编造。

## 0. 先说清板子身份（最重要）

**【强推断】Maicy 买的这块板不是 Guition 原厂 JC4832W535，而是
LCDWIKI / QDtech（深圳全动）ES3C35P 同款（或其克隆）。**
理由：任务给出的规格逐项与 ES3C35P 厂家规格书 V1.0 原文吻合——
ST77922、有效显示区 48.96×73.44mm、PCB 101.5×54.5mm、总厚 10mm、
充电电流实际 290mA、充电饱和电压 4.24V、RGB 三色灯一个 IO、
扩展 GPIO45/46、串口/I2C/喇叭/电池全是 1.25mm 座子——这些数字在
ES3C35P 规格书里是同一组原文值【已证，见来源 S1】。

而真正的 Guition JC4832W535 是 AXS15231B 驱动（与旧板
JC3248W535C 同系），QSPI 引脚 CS=45/SCLK=47/D0~D3=21/48/40/39、
背光 GPIO1、触摸 I2C 0x3B（SDA=4/SCL=8/INT=3）【已证，多源 S7/S8】，
与下表完全不同。商家页（spotpear）标题写 JC4832W535、Part Number
甚至写 JC3248W535，属商家混用型号【已证，S6】，不能按标题套引脚。

**因此下表全部是 ES3C35P 的数据。**到货第一件事【待实测】：
看 PCB 丝印（ES3C35P 丝印有 "3.5inch LCD Display / ESP32-S3
320x480 / Capacitive Touch" 类字样，个别批次丝印分辨率印错）、
I2C 扫描应见 0x55（触摸）+ 0x18（ES8311）；若扫到 0x3B 或丝印
JC4832/JC3248，则实际到手的是 Guition 系板，本表作废、按旧板
`hardware.md` 引脚走。

另注意批次差异【已证】：ES3C35P 存在旧版资料包/IO 表与现行
Wiki 引脚不一致的版本（社区实机确认现行 Wiki 表
CS10/SCK12/D0~D3=11/13/14/9/BL41/触摸 38/39/48/47@0x55 与其实物
一致，旧包为另一修订版，S9）。下表取现行规格书 + 原理图核对 +
实机验证三方一致的版本；克隆板仍可能改版，到货以 I2C 扫描和
点屏实测为准。

## 1. 引脚表（ES3C35P）

| 功能 | 引脚 | 证据 |
|---|---|---|
| LCD QSPI CS（低有效） | GPIO10 | 【已证】S1/S2/S3/S4 |
| LCD QSPI SCLK | GPIO12 | 【已证】同上 |
| LCD QSPI D0/D1/D2/D3 | GPIO11 / 13 / 14 / 9 | 【已证】同上 |
| LCD TE | GPIO42 | 【已证·原理图】S3（规格书引脚表漏列 TE，IO 表误标 D/C，以原理图为准） |
| LCD RST | 无独立 GPIO，与 ESP32 EN（CHIP_PU）同网，RESET 键同拉 | 【已证】S1/S2/S3 |
| 背光 | GPIO41，**高有效**，可 PWM；BSS138 N-MOS 切 LED 阴极，栅极有下拉、默认灭；背光 LED 正极接 3.3V | 【已证】S1/S2/S3 实机确认 |
| 触摸 I2C 地址 | **0x55**（ST77922 内置触摸） | 【已证】S1 原文 + S3 实机。个别网站写 0x38（S10）与规格书/实机矛盾，弃用 |
| 触摸 SDA / SCL | GPIO38 / GPIO39（与 ES8311、I2C 扩展座共用） | 【已证】S1/S3 |
| 触摸 INT | GPIO47，低有效（触摸时拉低） | 【已证】S1/S3（厂家 IO 表 xlsx 把 47/48 写反，原理图与 Wiki 一致） |
| 触摸 RST | GPIO48，低有效，**必须主动驱动**：拉低约 20ms→拉高→等 200~300ms 后才应答；悬空时时好时坏 | 【已证·实机】S3 |
| TF 卡 | **SDMMC 4-bit（SDIO）**：CLK=5、CMD=4、D0=6、D1=7、D2=2、D3=3；各线有板载上拉 | 【已证】S1/S2/S3。4-bit 可用，也可只用 1-bit 子集 |
| 功放使能 | GPIO1，**低有效**（拉低才出声），板载上拉、默认关断 | 【已证】S1/S3 实机 |
| I2S（对 ES8311 codec） | MCLK=17、BCLK=18、LRCK/WS=21、DOUT（ESP→codec）=15、DIN（codec→ESP）=16 | 【已证】S1/S3 |
| ES8311 I2C 地址 | 0x18（与触摸共用 GPIO38/39） | 【已证】S2/S3 实机 ID 确认 |
| 麦克风 | 板载下进式模拟 MEMS（原理图标 LMA2718B381-OA7），进 ES8311 MIC1P/N，无独立 GPIO；音频 3.3V LDO 单独供电 | 【已证】S2/S3 实机（个别样本麦克风电路有贴片偏移的个案，S3） |
| RGB 三色灯 | GPIO40，WS2812B 类单线时序，5V 供电 | 【已证】S1/S3 实机点亮确认 |
| 电池 ADC | GPIO8，分压比 2:1（读数×2 = 电池电压） | 【已证】S1/S2（分压电阻具体阻值【查不到】，手册只给倍率） |
| BOOT 键 | GPIO0，按下低；上电/复位时按住进下载模式，其余可作普通按键 | 【已证】S1/S2 |
| RESET 键 | 拉 CHIP_PU（EN）低，同时复位 LCD | 【已证】S1/S2 |
| 串口座 1.25mm 4P | U0TXD=GPIO43、U0RXD=GPIO44，另两脚 5V/GND（规格书把 43/44 都误写 "receive"，以原理图为准） | 【已证】S3；脚序实拍丝印 RXD/TXD/GND/5V（§8），通断【待实测】 |
| I2C 扩展座 1.25mm 4P | SDA=GPIO38、SCL=GPIO39 + 3.3V/GND | 【已证】S1 + 实拍丝印（§8） |
| 扩展座 1.25mm 4P | GPIO45、GPIO46 + GND、3.3V | 【已证】S1 + 实拍丝印（§8） |
| USB | Type-C 直连 ESP32-S3 原生 USB（GPIO19/20），USB-Serial-JTAG 下载/日志，免按 BOOT | 【已证】S1/S2 |
| 不可用 | GPIO19/20（USB）、26~32（Flash）、33~37（Octal PSRAM） | 【已证】S3 |

触摸协议要点【已证·实机，S3】：I2C 400kHz，**16 位大端寄存器
地址**，写地址后 repeated-start 再读；0x0000 固件版本、0x0005
maxX/maxY/maxTouches、0x0010 状态（bit3=有坐标）、0x0014 起
每点 8 字节报告块，必须整块一次读完（部分读会留旧点）；竖屏
320×480 坐标与显示 1:1、无需交换/镜像。用 8 位寄存器地址读会
误返 info 块，不要用。

显示要点【已证·实机，S3】：QSPI 40MHz、mode 0、命令 32 位
（0x02<<24|cmd<<8）、像素 0x32<<24|0x2C<<8；无 LCD RST GPIO，
init 前发软件复位 0x01；须用厂家 63 条 init 表（乐鑫默认
ST77922 表是 532×300 面板、不能用）；CASET 起止须 4 像素对齐；
RGB565 大端。init 表本身不在本报告抄录（许可证见 §5），移植时
从厂家资料包/示例提取事实参数、自写驱动。

手册勘误【已证】：用户手册触摸小节写 "2.8 寸 FT6336G" 是从
别型号抄来的残留，与规格书、原理图、实机（ST77922 内置触摸
0x55）矛盾，弃用。背光电流规格书 120mA、Wiki 旧版 79mA，
两版不一致【待实测】，续航估算按大值保守。

## 2. 音频链

- codec：ES8311【已证】，I2C 0x18 配置，I2S 双工（引脚见上表），
  ESP32 做 I2S 主机、MCLK=256fs（实机 16kHz 验证，S3）。
- 功放：型号两说——用户手册写 **FM8002E**【S2】，社区按原理图
  记 **SC8002B**【S3】，同为富满 8002 系 BTL 功放、SHUTDOWN
  脚高电平关断；板上 GPIO1 低有效使能、上拉默认关【已证】，
  即**固件可关断**，与旧板 NS4168 使能拉死常开（静态约 13mA）
  完全不同。
- 静态电流：FM8002E 约 4.4mA、SC8002B 典型 6.5mA（均为 5V、
  无信号 datasheet/分销参数，S11）；关断电流典型 0.6µA【已证·
  datasheet】。阅读器不用喇叭时保持 GPIO1 高即可，功放静态
  消耗可忽略；但 ES8311 与音频 LDO 不受 GPIO1 控制，其静态
  电流【查不到】板级实测值【待实测】整机睡眠电流时一并量。
- 喇叭座 1.25mm 2P，最大 1.5W@8Ω / 2W@4Ω【已证，S1】。

## 3. 供电拓扑（核心结论）

```
Type-C 5V ──▶ +5V 网 ──┬──▶ TP4054 VCC ──BAT──▶ 电池座 JP1（1.25mm 2P）── 3.7V 电芯
                       ├──▶ ME6217C33M5G LDO ×2 ──▶ 3.3V（主）/ 3.3V（音频）
                       ├──▶ 功放 / RGB 灯（5V 轨）
                       └──▶ Q3（P-MOS）栅极：USB 在=5V→Q3 关断，电池与 +5V 网断开
电芯 ──▶ Q3（USB 不在时栅极下拉→导通）──▶ +5V 网（此时实际 = 电池电压 3.0~4.24V）──▶ 两颗 LDO ──▶ 3.3V
```

- 充电芯片 **TP4054**【已证，S2/S3】：单节锂电线性 CC/CV 充电，
  PROG 电阻定电流，板上实际 290mA、饱和电压规格书 4.24V
  （TP4054 本体预置 4.2V±1%，4.24 在容差内）；C/10 终止、
  自动复充、热调节。TP4054 本身**没有**电源路径管理、没有
  升压、没有放电保护【已证，datasheet S12】，路径切换靠板上
  Q3 P-MOS + 栅极下拉电阻 R13【已证，S2 手册逐句说明】。
- **电池座直连 3.7V 电芯：可行，就是设计用法**【已证】。规格书
  明写电池座接 3.7V 聚合物锂电、可充电也可供电。旧方案的
  充放电一体板 + 升压 5V + JST 喂 VIN 整套**不再需要**。
- **没有 IP5306 类小电流自动关断**【已证·拓扑】：链路里没有
  升压芯片、没有轻载检测逻辑，Q3 只看 USB 在不在。睡眠电流
  再低也不会被断电——旧板第一验收命门在这块板上不存在。
- **边充边放：成立且干净**【已证·拓扑，S2】。USB 在时系统由
  USB 5V 供电、Q3 把电池与系统轨断开，TP4054 独立给电池充电，
  负载不偷充电电流、C/10 终止判断不受负载干扰。USB 拔掉瞬间
  Q3 导通切电池，切换瞬间是否掉电复位【待实测】（靠轨上电容
  撑，厂家未给指标）。
- **无升压、LDO 直降**【已证】：两颗 ME6217C33M5G（主/音频各
  一颗，800mA、压差约 100~200mV@300mA、静态约 100µA/颗，
  S13）。电池供电时 +5V 网 = 电池电压，电池降到约 3.5V 以下
  3.3V 轨开始跟随跌落【强推断，由压差推得】，ESP32-S3 工作
  电压下限 3.0V、背光 LED 正极挂 3.3V 会先变暗。固件应把
  约 3.5V 当"电量空"处理，不要用到电芯保护板跳闸。LDO 线性
  降压效率 = 3.3/Vbat（满电约 78%、3.7V 时约 89%），无升压
  损耗但也无稳压余量，续航估算按此口径、不要套旧板 85%×85%。
- **放电保护：板上没有**【已证·拓扑】。TP4054 不管放电，
  Q3 不限流不断压，电芯过放只能靠电芯自带 PCM。**电芯必须
  带保护板**，且固件低电关机阈值要高于 PCM 跳闸点。电池座
  极性不统一、插前对红黑线与板上标注，反接烧板【待实测】到货
  先量座子极性。
- 电量检测：GPIO8 ADC、分压 2:1【已证】，是真电池电压（不像
  旧板 GPIO5 假满电）。但 USB 充电时读到的是充电中的电池端
  电压、偏高；且无 VBUS 感测脚【已证·引脚表无此项】，固件
  无法直接知道是否在充电，只能由电压趋势推断【强推断】。
  TP4054 的 CHRG 状态脚是否引到 LED/GPIO【查不到】，手册
  未提充电指示灯【待实测】看板上有无充电灯。
- Type-C：CC 有 5.1kΩ 下拉（手册 R7/R8 pull-down）【已证，
  S2】，PD 充电头应能给 5V【强推断，待实测】；VBUS 经肖特基
  D8 防反灌进 +5V 网。充电 290mA 对 3000mAh 电芯约 10 小时
  充满量级，慢充要有心理预期【估算】。
- 串口座也带电源脚且有 Q5 防反电路【已证，S2】，可从串口座
  喂 5V；与 Type-C/电池同时接的互斥关系【待实测】，不要三路
  同时上电试。

## 4. Strapping / BOOT / RESET 注意点

ESP32-S3 strapping 脚 GPIO0/3/45/46【已证，S14】，本板占用情况：

- GPIO0 = BOOT 键（板载上拉）：正常高、按住复位进下载。
- **GPIO3 = SD D3**，板载上拉。GPIO3 只在烧了
  EFUSE_STRAP_JTAG_SEL 时才决定 JTAG 来源，默认 eFuse 下被
  忽略【已证】，上拉高无害；不要去烧那个 eFuse。
- **GPIO45/46 在扩展座上裸引出**：GPIO45 复位时必须低
  （高 = VDD_SPI 1.8V，3.3V Flash/PSRAM 起不来），GPIO46
  复位时须低才能进下载模式。外接电路绝不能在复位期间拉高
  这两脚；扩展座电源脚实拍丝印为 3.3V【已证·实拍，§8】，
  接外设前仍建议万用表复核实际电压。
- JTAG 四脚 GPIO39~42 被 SCL/RGB/背光/TE 占用，硬件 JTAG
  不可用，靠 USB-Serial-JTAG【已证·引脚表】。
- LCD RST 与 EN 同网：无法独立复位屏，刷机后屏黑先整机断电
  重上（社区实测经验，S4）；固件 init 前发软件复位 0x01。
- 触摸 RST（GPIO48）与 LCD RST 不是一回事，触摸必须按 §1
  时序单独脉冲。

## 5. 来源与许可证

- S1 厂家规格书 V1.0（QDtech，2025-06-14）：https://www.lcdwiki.com/res/ES3C35P/3.5inch_IPS_ESP32-S3_Specification_V1.0.pdf
- S2 厂家用户手册（含原理图逐电路说明）：https://www.lcdwiki.com/res/ES3C35P/3.5inch_IPS_ESP32-S3_User_Manual.pdf
- S3 社区实机 bring-up 记录（原理图核对 + 2026-12-11 实机验证）：https://git.baumann.gr/adebaumann/ES3C35P/src/commit/f1c137eb97ef9acbd7446e26cfefc58e57b89c4d/BOARD.md
- S4 LCD Wizard 引脚预设页（数据集 CC BY 4.0）：https://lcdwizard.com/boards/lcdwiki-es3c35p
- S6 商家页（标题 JC4832W535）：https://spotpear.cn/shop/ESP32-S3-3.5-inch-LCD-Captive-TouchScreen-Display-480x320-Tablet-MP3-Video-Weather-Clock.html
- S7 真 JC4832W535/JC3248W535C 引脚（AXS15231B）：https://spotpear.com/ESP32-S3-3.5-inch-LCD-Captive-TouchScreen-Display-480x320-Tablet-MP3-Video-Weather-Clock/forum-answer/317.html
- S8 ESPHome issue（JC4832W535 CS=45）：https://github.com/esphome/esphome/issues/10722
- S9 ES3C35P 批次差异实机记录：https://github.com/jimgat/cym/blob/HEAD/docs/hardware/hosyond-s3-family.md
- S10 写触摸 0x38 的网站（与规格书矛盾，弃用）：https://esp32s.com/wiki/es3c35p-esp32-s3-35-inch-display-setup/
- S11 功放参数：https://www.lcsc.com/product-detail/Audio-Amplifiers_Shenzhen-Fuman-Elec-SC8002B_C82124.html
- S12 TP4054 datasheet：https://mm.digikey.com/Volume0/opasdata/d220001/medias/docus/5014/TP4054.pdf
- S13 ME6217 datasheet 摘录：https://partsplanai.com/datasheet/fa5da3a17123585b4e30e5a03b389a659cf028f6cef5bf8d08e52c1169b7fb90/microne-me6217c33m5g
- S14 ESP32-S3 strapping（引 datasheet v2.2）：https://datasheetvend.com/blog/esp32-s3-strapping-pins

许可证：S1/S2 厂家文档未标注许可证（专有资料，只取事实）；
S3 仓库未标注许可证【查不到】，只取事实、不抄代码/init 表；
S4 数据集 CC BY 4.0。本报告所有结论均为引脚/拓扑事实，未抄录
任何外部代码，未使用 CC-NC 代码。

## 6. 查不到 / 待实测清单

查不到：电池 ADC 分压电阻阻值、TP4054 CHRG 指示灯有无、
ES8311+音频 LDO 静态电流、克隆板与 ES3C35P 原厂板的逐项差异。
（扩展座电源脚与各座子脚序已由 2026-12-31 实拍丝印补齐，见 §8。）

到货验收顺序建议：①丝印 + I2C 扫描（0x55/0x18）定身份；
②量电池座极性、扩展座 VCC、CC 对地电阻；③点屏 + 触摸 +
TF 4-bit 读写；④电池直连跑睡眠电流、USB 插拔切换不复位、
充电电流/饱和电压实测；⑤低电 3.5V 附近 3.3V 轨跌落点。

## 7. 优点利用相关硬件事实（2026-12-26 追加核验）

- **TE 已引出到 GPIO42**【已证·原理图+实机，S3】：原理图网名 TE
  （厂家 IO 表误标 D/C、规格书引脚表漏列）；社区实机观察到该脚
  电平随帧变化。ST77922 datasheet 有 TEON (0x35)/TEOFF (0x34)
  命令、两种 TE 行模式【已证，S15】；xiaozhi-esp32 的 ES3C35P
  板级 init 收尾即发 0x35 开 TE【已证·实机工程，S16】。结论：
  撕裂同步（等 TE 边沿再刷帧）硬件条件具备；TE 极性/脉宽与
  帧率对应关系【待实测】示波器或 GPIO 中断计数确认，固件先发
  TEON 再开中断。
- **触摸 INT=GPIO47（低有效）、RST=GPIO48（低有效）**【已证，
  S1/S3】：INT 可作下降沿中断唤醒/触发读坐标，不必轮询；
  RST 必须固件主动脉冲（低约 20ms→高→等 200~300ms），悬空
  时触摸时好时坏【已证·实机，S3】。显示 SLPIN 后触摸是否还
  应答、INT 是否还能唤醒【查不到】公开证据【待实测】——这是
  "熄屏触摸唤醒"能否成立的关键，到货必测。
- **背光是 GPIO PWM，不是驱动 IC 亮度命令**【已证】：GPIO41
  高有效、LEDC PWM 调光（社区实机用 25kHz，S16），BSS138 切
  LED 阴极、栅极下拉默认灭（S2）。ST77922 虽有 WRDISBV
  (0x51)/WRCTRLD (0x53) 亮度命令，但 datasheet 写明它只驱动
  芯片的 LEDPWM 输出脚去控制外部 LED 驱动 IC【已证，S15
  §9.7】；本板背光回路里没有这条线（手册背光电路只有
  GPIO41+Q4，S2），故 **0x51/0x53 在本板预计无任何效果**
  【强推断】，不要指望用它调光或关背光，亮度一律走 GPIO41
  PWM。CABC/SRE (0x55) 同理预计无效【强推断】。
- **显示休眠 SLPIN (0x10)/SLPOUT (0x11)**【已证·datasheet，
  S15】：Sleep In 停 DC/DC、内部振荡与面板驱动，只留 MCU
  接口与显存内容（帧缓冲保留、唤醒不用重画）；厂家/xiaozhi
  init 均以 SLPOUT (0x11)+120ms→DISPON (0x29) 收尾，证明
  本面板 SLPOUT 路径可用【已证·实机工程，S16】。SLPIN 在
  本板实机进出与电流降幅【待实测】（公开资料无本板实测值；
  datasheet 功耗表该项为 TBD）。DISPOFF (0x28)/DISPON
  (0x29) 只关输出不关驱动，可作快速熄屏【已证·datasheet】。
- **Partial mode**：PTLON (0x12) + Partial Area (0x30/0x31)
  datasheet 明确支持，NORON (0x13) 退出；功耗等级表把
  partial 列为比全屏低一档【已证·datasheet，S15】。但商家
  示例/社区工程均未见在本板实际启用 partial 的记录【查不到
  实机证据】，且本板 CASET 须 4 像素对齐、partial 区域与
  扫描方向的实际表现【待实测】。可作为省电实验项，不要在
  未实测前写进续航承诺。
- **Idle mode** IDMON (0x39)/IDMOFF (0x38)：8 色低功耗显示，
  datasheet 支持【已证】，本板无实机启用记录【待实测】；
  阅读器黑白文字场景理论契合，效果与色偏实测后再定。
- **Deep Standby DTSB (0x4F) 禁止使用**【已证·datasheet，
  S15】：退出只能靠 RESX 低脉冲 >1ms，而本板 RESX 与 ESP32
  EN 同网、无独立 LCD RST GPIO，进了只能整机复位（与旧板
  同一坑）。固件须确保任何路径不发 0x4F。
- 垂直滚动 VSCRDEF (0x33)/VSCSAD (0x37) datasheet 支持
  【已证】，本板无实机记录【待实测】；硬件滚动若可用可省
  整帧重绘，列为实验项。

追加来源：
- S15 ST77922 datasheet Preliminarily 0.1（Sitronix，乐鑫镜像，
  专有文档只取事实）：https://dl.espressif.com/AE/esp-iot-solution/ST77922_SPEC_V0.1.pdf
- S16 xiaozhi-esp32 ES3C35P 适配实录（init 含 0x11/0x29/0x35、
  背光 25kHz PWM、INT47/RST48）：https://blog.csdn.net/gitblog_00706/article/details/168656680

## 8. 实拍照片核验（2026-12-31，Maicy 到货实拍）

照片：正面 `33577027c1fdb2530c1fe931f83dd254.jpg`、背面
`921a67d011c8cab94ded65dfa544c89b.jpg`（Maicy 媒体库）。
方向约定：背面照片中 USB-C 在右短边、IO/I2C/BAT/UART 座子在
上长边、TF/SPEAKER 在下长边；下表脚序均为该视角左→右。
结论：**无不一致项**；身份丝印与 §0 预测逐字吻合，座子脚序与
BAT 极性由丝印补齐；芯片具体型号标记多看不清，仍待 I2C 扫描
（0x55/0x18）与上电实测定身份。

### 一致（实拍确认）

- **身份丝印**：背面大字 `3.5" LCD Display / ESP32-S3 320x480 /
  Capacitive Touch`，与 §0 预测的 ES3C35P 类丝印逐字一致；
  板上无 JC4832/JC3248/ES3C35P 字样。支持 ES3C35P 同款判断，
  但驱动身份仍以 I2C 扫描为准。
- **I2C 座**：丝印 `(SDA)IO38 / (SCL)IO39 / GND / 3.3V`，
  与引脚表 SDA38/SCL39 一致，脚序左→右即此序。
- **扩展座**：丝印 `IO45 / IO46 / GND / 3.3V`，与引脚表一致；
  电源脚是 **3.3V**（原【查不到】，现已证·丝印）。
- **BAT 座极性**：丝印 `+` 在左（靠 I2C/RGB 一侧）、`-` 在右
  （靠 UART/USB 一侧）。接电芯转接线前仍须按此对红（+）黑（-）
  复核插头线序，不要只看插头外观。
- **UART 座**：丝印 `RXD / TXD / GND / 5V`，电源脚为 5V，
  与 §3 串口座可喂 5V 一致。
- **SPEAKER 座**：下长边靠 USB 半侧 2P 座，丝印 SPEAKER，
  旁有 SOP-8 功放；座旁无 +/- 丝印（喇叭无极性，不影响）。
- **TF 槽**：背面下长边、MIC 半侧，金属壳焊脚在靠板心一侧、
  插卡口朝下长边（与 SPEAKER 同侧），与外壳侧壁插卡设计一致；
  槽旁两排上拉电阻可见，与 SDMMC 4-bit 板载上拉一致（旁证）。
- **BOOT/RESET/USB-C**：右短边，BOOT 在 USB-C 上方、RESET 在
  下方（背面视角），丝印清晰；USB-C 为板边贴片座。
- **MIC**：正面 MIC 短边（照片左短边）靠角处丝印 MIC + 收音孔，
  与尺寸图位置一致。
- **安装孔**：四角各一孔，正反面均可见，与尺寸图一致。
- **RGB 灯**：上长边 I2C 座与 BAT 座之间白色方形 LED，旁有
  +/- 丝印，与 GPIO40 WS2812B 类单灯一致（引脚本身照片不可证）。
- **ESP32-S3**：背面 QFN 芯片乐鑫 logo 与 ESP32-S3 字样可辨，
  旁 SOP-8 为外置 Flash，位置与裸芯片（非模组）设计一致。
- **ES8311 / 充电芯片位置**：FPC 与 USB 半侧之间有 QFN-20 小芯片
  （位置与 ES8311 一致）；BAT 与 UART 之间有 SOT-23-5 类小芯片
  及 MOS/阻容（位置与 TP4054 + Q3 路径切换一致）。

### 不一致

- 无。

### 照片看不清 / 不能由照片定案

- Flash 标记疑似 `25Q128`（Z 字 logo），若属实为 16MB，
  但字迹模糊，容量以 esptool 读 ID 为准，不要按照片定案。
- 功放标记疑似 `8002E`，与手册 FM8002E 方向一致，
  但不能排除 SC8002B，型号仍按 §2 两说保留。
- ES8311、TP4054、LDO 标记均看不清，型号靠位置推断，
  以 I2C 扫描（ES8311 应答 0x18）与充电实测为准。
- 触摸驱动（ST77922 内置 vs AXS15231B）照片不可见，
  I2C 扫描见 0x55 才算定身份；扫到 0x3B 则本表作废（§0）。
- 各座子实际通断、BAT 座与转接线插头配合、TF 插卡手感、
  座子高度等外壳复核项，照片不能替代卡尺与万用表。

## 9. 真机 I2C 扫描实测（2026-12-31 23:06 CST，Maicy 本机）

验收固件（`-Acceptance -BoardJc4832`）开机自动扫描，
SDA=GPIO38 / SCL=GPIO39 / RST=GPIO48 脉冲后遍历
0x08..=0x77，原始日志：

```
I2CSCAN found 0x18 <- ES8311 codec (expected)
I2CSCAN found 0x28
I2CSCAN found 0x55 <- ST77922 touch (expected)
I2CSCAN done: 0x18,0x28,0x55(PASS-ES3C35P-like) timeouts=0
I2CSCAN VERDICT PASS: 0x55+0x18 present, ES3C35P-like board identity confirmed
```

结论：**板子身份定案【已证·本机实测】**——0x55（ST77922
内置触摸）+ 0x18（ES8311）与 ES3C35P 同款预测一致，
未扫到 0x3B，Guition AXS15231B 系排除；本引脚表与
直连供电方案继续有效。厂家出厂 LVGL 演示固件上电
即亮（Maicy 实拍），屏/背光本体正常。

### 0x28 是什么【查不到定案，推断分级】

- 社区 ES3C35P bring-up 记录在同款板上同样扫到 0x28，
  原文标注 "purpose unknown"【已证·多源一致】：
  https://git.baumann.gr/adebaumann/ES3C35P/src/commit/f1c137eb97ef9acbd7446e26cfefc58e57b89c4d/BOARD.md
  即 0x28 是这块板的设计内器件/地址，不是 Maicy 这块
  的个案异常，也不影响 0x55/0x18 判定。
- 原理图器件清单（§1/§2）里没有标 I2C 地址 0x28 的
  独立芯片【查不到】。候选推断（均【弱推断】，无原文
  支撑，不要据此写驱动）：ST77922 触摸子系统的第二
  地址（部分 Sitronix TDDI 把触摸调试/固件升级口放在
  另一地址）；或板上未在规格书列出的小器件（如
  IO 扩展/电量计类，0x28 是 PCF8574/部分 fuel gauge
  的常见地址段）。ES8311 本体只有 0x18 一个地址，
  不是 codec 的第二地址【强推断，datasheet 地址脚
  只决定 0x18/0x19】。
- 处理口径：固件不访问 0x28；将来若要定案，用验收
  固件对 0x28 做只读寄存器探查（读 ID 类寄存器、
  触摸 RST 前后是否应答变化）再下结论，禁止盲写。
