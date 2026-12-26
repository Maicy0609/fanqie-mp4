//! 板级引脚常量 — feature `board-jc4832` 切换两套板子。
//!
//! - 默认（关）：JC3248W535C_I_Y（ESP32-S3 + AXS15231B），
//!   数值来自方案书 §4「硬件引脚」表（厂家 BSP + 原理图 V1.0）。
//! - `board-jc4832`（开）：商家标题 JC4832W535 类板，强推断为
//!   LCDWIKI/QDtech ES3C35P 同款（ST77922），数值来自
//!   docs/board-jc4832w535-pins.md（ES3C35P 规格书/原理图/
//!   社区实机三方一致）。**到货必须看 PCB 丝印 + I2C 扫描
//!   （0x55 触摸/0x18 ES8311）复核**；扫到 0x3B 说明是
//!   Guition AXS15231B 系板，本套引脚作废。移植说明见
//!   docs/st77922-port.md。
//!
//! 改任何一个脚之前先回对应文档核对，不要凭同类板子经验套。
//!
//! ## Strapping / 冲突注意事项
//!
//! - ESP32-S3 strapping 脚只有 GPIO0、3、45、46。
//! - 旧板 GPIO45 = LCD CS，复位时必须为低（高电平切
//!   VDD_SPI 1.8V），不要给 CS 加上拉、不要提前配输出高。
//! - 新板 GPIO3 = SD D3（板载上拉）：默认 eFuse 下 strapping
//!   作用被忽略，上拉无害；不要烧 EFUSE_STRAP_JTAG_SEL。
//!   GPIO45/46 裸引出到扩展座，复位时都必须为低，外接电路
//!   不得在复位期间拉高（本固件不用这两脚）。
//! - GPIO0 = BOOT（两板同）：按住上电/复位进下载模式；
//!   深睡唤醒不要用 BOOT（见 power 模块）。
//! - 两板 JTAG 四脚 GPIO39~42 均被占用，硬件 JTAG 不可用。
//! - 8MB Octal PSRAM 占用 GPIO33~37，不要分配功能。

/// 屏幕分辨率（竖屏原生方向，两板同 320×480）。
/// 90°/270° 硬件旋转两板均不可靠（旧板 MADCTL MV 实测
/// 无效；ST77922 组件默认禁用 supports_madctl_mv），
/// 旋转只能软件做 0°/180°。
pub const LCD_WIDTH: u16 = 320;
pub const LCD_HEIGHT: u16 = 480;

/// 板名（日志用）。
#[cfg(not(feature = "board-jc4832"))]
pub const BOARD_NAME: &str = "JC3248W535C_I_Y (AXS15231B)";
#[cfg(feature = "board-jc4832")]
pub const BOARD_NAME: &str = "JC4832W535-class / ES3C35P-like (ST77922)";

// ---- LCD QSPI ----
// 旧板 CS=45 是 strapping 脚，见模块头；新板 CS=10 无此坑。
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_CS: i32 = 45;
#[cfg(feature = "board-jc4832")]
pub const LCD_CS: i32 = 10;
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_SCLK: i32 = 47;
#[cfg(feature = "board-jc4832")]
pub const LCD_SCLK: i32 = 12;
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_DATA0: i32 = 21;
#[cfg(feature = "board-jc4832")]
pub const LCD_DATA0: i32 = 11;
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_DATA1: i32 = 48;
#[cfg(feature = "board-jc4832")]
pub const LCD_DATA1: i32 = 13;
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_DATA2: i32 = 40;
#[cfg(feature = "board-jc4832")]
pub const LCD_DATA2: i32 = 14;
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_DATA3: i32 = 39;
#[cfg(feature = "board-jc4832")]
pub const LCD_DATA3: i32 = 9;
/// TE（撕裂效应）输出。须先发 TEON(0x35) 才有输出。
/// 旧板第一版不用 TE 防撕裂，仅留常量；新板 display 模块
/// 发 TEON + 边沿探测，探测到才启用等 TE 刷新（极性/脉宽
/// 待实测，docs/st77922-port.md §5 清单 2）。
#[cfg(not(feature = "board-jc4832"))]
pub const LCD_TE: i32 = 38;
#[cfg(feature = "board-jc4832")]
pub const LCD_TE: i32 = 42;
/// LCD RST：两板都与 ESP32 EN 同网、无独立 GPIO，
/// reset_gpio_num 必须填 -1，init 走软件复位 0x01。
/// Deep Standby 退出需 RESX 脉冲，两板都只能靠整机复位
/// → 禁止发 DTSB(0x4F)/进 Deep Standby（见 power/display）。
pub const LCD_RST: i32 = -1;

// ---- 背光 ----
/// 高有效，LEDC PWM。旧板 GPIO1 驱动 AO3402 切 LED 阴极；
/// 新板 GPIO41 经 BSS138 切阴极、栅极下拉默认灭、LED 正极
/// 接 3.3V。ST77922 的 WRDISBV(0x51) 只驱动 LEDPWM 脚、
/// 本板未接，预计无效，亮度一律走这里 PWM。
#[cfg(not(feature = "board-jc4832"))]
pub const BACKLIGHT: i32 = 1;
#[cfg(feature = "board-jc4832")]
pub const BACKLIGHT: i32 = 41;

// ---- 触摸（驱动 IC 内置 TP，I2C）----
/// 旧板 AXS15231B 内置 TP 地址 0x3B；新板 ST77922 内置
/// 触摸 0x55（16 位大端寄存器地址，见 touch 模块）。
#[cfg(not(feature = "board-jc4832"))]
pub const TOUCH_I2C_ADDR: u8 = 0x3B;
#[cfg(feature = "board-jc4832")]
pub const TOUCH_I2C_ADDR: u8 = 0x55;
/// 旧板注意原理图 ESP 侧上拉短桩 TP_SCL/TP_SDA 网名标反，
/// 按 SDA=4 / SCL=8 接（方案书 §4）。新板 SDA=38 / SCL=39，
/// 与 ES8311(0x18)、I2C 扩展座共用总线。
#[cfg(not(feature = "board-jc4832"))]
pub const TOUCH_SDA: i32 = 4;
#[cfg(feature = "board-jc4832")]
pub const TOUCH_SDA: i32 = 38;
#[cfg(not(feature = "board-jc4832"))]
pub const TOUCH_SCL: i32 = 8;
#[cfg(feature = "board-jc4832")]
pub const TOUCH_SCL: i32 = 39;
/// INT：旧板 GPIO3（原理图 R17 接通、无外部上拉用内部
/// 上拉，空闲高、触摸重复负脉冲，下降沿计数；是否真能
/// 唤醒睡眠待实测）。新板 GPIO47 低有效（触摸时拉低）；
/// 注意 47 不是 RTC GPIO（0~21），deep sleep EXT1 唤醒
/// 不可用、light sleep GPIO 唤醒可用（见 power 模块）。
#[cfg(not(feature = "board-jc4832"))]
pub const TOUCH_INT: i32 = 3;
#[cfg(feature = "board-jc4832")]
pub const TOUCH_INT: i32 = 47;
/// 触摸 RST：旧板无独立脚（-1）；新板 GPIO48 低有效，
/// 必须主动脉冲（低约 20ms→高→等 200~300ms）才应答，
/// 悬空时好时坏（touch 模块初始化时序）。
#[cfg(not(feature = "board-jc4832"))]
pub const TOUCH_RST: i32 = -1;
#[cfg(feature = "board-jc4832")]
pub const TOUCH_RST: i32 = 48;

// ---- TF 卡 SDMMC ----
/// 旧板 1-bit：CLK=12 / CMD=11 / D0=13，DAT1/DAT2 只有
/// 上拉无 GPIO 无法 4-bit。新板 4-bit：CLK=5 / CMD=4 /
/// D0~D3=6/7/2/3，各线板载上拉。
#[cfg(not(feature = "board-jc4832"))]
pub const SD_CLK: i32 = 12;
#[cfg(feature = "board-jc4832")]
pub const SD_CLK: i32 = 5;
#[cfg(not(feature = "board-jc4832"))]
pub const SD_CMD: i32 = 11;
#[cfg(feature = "board-jc4832")]
pub const SD_CMD: i32 = 4;
#[cfg(not(feature = "board-jc4832"))]
pub const SD_D0: i32 = 13;
#[cfg(feature = "board-jc4832")]
pub const SD_D0: i32 = 6;
#[cfg(not(feature = "board-jc4832"))]
pub const SD_D1: i32 = -1;
#[cfg(feature = "board-jc4832")]
pub const SD_D1: i32 = 7;
#[cfg(not(feature = "board-jc4832"))]
pub const SD_D2: i32 = -1;
#[cfg(feature = "board-jc4832")]
pub const SD_D2: i32 = 2;
#[cfg(not(feature = "board-jc4832"))]
pub const SD_D3: i32 = -1;
#[cfg(feature = "board-jc4832")]
pub const SD_D3: i32 = 3;
/// SDMMC 总线宽度：旧板写死 1，新板 4。
#[cfg(not(feature = "board-jc4832"))]
pub const SD_WIDTH: u8 = 1;
#[cfg(feature = "board-jc4832")]
pub const SD_WIDTH: u8 = 4;
/// 旧板 DAT3/CS 直连 GPIO10：1-bit 模式必须保持高电平，
/// 否则卡进 SPI 协议模式。新板 D3 是 4-bit 数据线，
/// 无此脚（-1，storage 不驱动）。
#[cfg(not(feature = "board-jc4832"))]
pub const SD_D3_CS_HOLD_HIGH: i32 = 10;
#[cfg(feature = "board-jc4832")]
pub const SD_D3_CS_HOLD_HIGH: i32 = -1;

// ---- 按键 ----
/// BOOT 键（两板 GPIO0）。下载模式与深睡唤醒的坑见
/// 模块头 / power 模块。
pub const BOOT_BUTTON: i32 = 0;

// ---- 音频 ----
// 旧板 NS4168 功放使能拉死常开（静态约 13mA，固件关不掉），
// I2S 脚仅作记录、阅读器不初始化，不要挪作他用。
#[cfg(not(feature = "board-jc4832"))]
pub const AMP_LRCLK: i32 = 2;
#[cfg(not(feature = "board-jc4832"))]
pub const AMP_BCLK: i32 = 42;
#[cfg(not(feature = "board-jc4832"))]
pub const AMP_DIN: i32 = 41;
/// 新板功放使能 GPIO1 **低有效**（拉低出声），板载上拉
/// 默认关；阅读器不用喇叭，main 启动拉高确保关断，
/// 静态消耗可忽略（与旧板常开完全不同）。
#[cfg(feature = "board-jc4832")]
pub const AMP_ENABLE: i32 = 1;
/// 新板 ES8311 codec I2C 地址（与触摸共用 GPIO38/39）。
/// 阅读器不初始化音频，仅记录防地址冲突误判。
#[cfg(feature = "board-jc4832")]
pub const ES8311_I2C_ADDR: u8 = 0x18;
// 新板 I2S（对 ES8311）引脚记录：MCLK=17 BCLK=18
// LRCK=21 DOUT=15 DIN=16，阅读器不初始化。
#[cfg(feature = "board-jc4832")]
pub const I2S_MCLK: i32 = 17;
#[cfg(feature = "board-jc4832")]
pub const I2S_BCLK: i32 = 18;
#[cfg(feature = "board-jc4832")]
pub const I2S_LRCK: i32 = 21;
#[cfg(feature = "board-jc4832")]
pub const I2S_DOUT: i32 = 15;
#[cfg(feature = "board-jc4832")]
pub const I2S_DIN: i32 = 16;
/// 新板 WS2812B 类 RGB 三色灯 GPIO40（5V 供电），
/// 阅读器默认不点（省电），仅记录。
#[cfg(feature = "board-jc4832")]
pub const RGB_LED: i32 = 40;

// ---- 电池 ADC ----
/// 旧板 GPIO5 是假满电（JST 空置读 IP5306 充电目标电压），
/// **固件必须忽略**，唯一例外是验收模式打印原始值。
#[cfg(not(feature = "board-jc4832"))]
pub const BATTERY_ADC_FAKE: i32 = 5;
/// 新板无假满电脚；-1 仅为 acceptance 模式编译占位
/// （acceptance 的 ADC 通道仍是旧板口径，未适配新板）。
#[cfg(feature = "board-jc4832")]
pub const BATTERY_ADC_FAKE: i32 = -1;
/// 新板 GPIO8 真电池电压，分压 2:1（读数×2=电池电压）；
/// USB 充电时读数偏高、无 VBUS 感测脚，约 3.5V 当电量空
/// （LDO 跌落点），低电关机阈值须高于电芯 PCM 跳闸点。
/// 尚未接电量模型（docs/st77922-port.md §5 清单 12）。
#[cfg(feature = "board-jc4832")]
pub const BATTERY_ADC: i32 = 8;
#[cfg(feature = "board-jc4832")]
pub const BATTERY_ADC_DIVIDER: u32 = 2;

// ---- UART0（两板同）----
pub const UART0_TX: i32 = 43;
pub const UART0_RX: i32 = 44;

/// RTC GPIO 范围 GPIO0~21：EXT1 唤醒只能用这组脚。
/// 旧板触摸 INT(3) 在范围内；新板 INT(47) 不在，
/// deep sleep 不能靠触摸唤醒（power 模块守卫）。
pub const RTC_GPIO_MAX: i32 = 21;
