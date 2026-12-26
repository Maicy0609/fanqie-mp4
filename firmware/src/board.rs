//! 板级引脚常量 — JC3248W535C_I_Y（ESP32-S3 + AXS15231B）
//!
//! 全部数值来自方案书 §4「硬件引脚」表（厂家 BSP + 原理图 V1.0 核对）。
//! 改任何一个脚之前先回方案书核对，不要凭同类板子经验套。
//!
//! ## Strapping / 冲突注意事项（方案书 §4，必读）
//!
//! - ESP32-S3 strapping 脚只有 GPIO0、3、45、46。
//! - **GPIO45 = LCD CS，复位时必须为低**：高电平会把 VDD_SPI 切到
//!   1.8V，3.3V Flash/PSRAM 直接无法工作。固件和外加电路都不能在
//!   复位期间拉高它，**不要给 CS 加上拉**。SPI 驱动初始化前它靠
//!   芯片内部下拉保持低，不要提前把 GPIO45 配成输出高。
//! - GPIO0 = BOOT：按住上电/复位进下载模式（须 GPIO46 同时为低）。
//!   深睡唤醒不要用 BOOT（按住唤醒可能进下载模式，见 power 模块）。
//! - GPIO46 引到 P2 排针：外接电路拉高它会同时破坏下载模式，
//!   复位时保持低。本固件不使用 GPIO46。
//! - GPIO3 = 触摸 INT，同时是 strapping 脚：无内部上下拉、浮空，
//!   靠 INT 空闲高定电平；固件侧开内部上拉（见 touch 模块）。
//! - JTAG 四脚 GPIO39~42 全被占用（39/40=QSPI D3/D2、
//!   41/42=功放 DIN/BCLK），硬件 JTAG 不可用，靠 USB-Serial-JTAG /
//!   UART 日志。
//! - 8MB Octal PSRAM 芯片层占用 GPIO33~37，WROOM-1 上不可用，
//!   不要把任何功能分配到这组脚。

/// 屏幕分辨率（竖屏原生方向）。90°/270° 硬件旋转本板实测无效
/// （MADCTL MV 位），旋转只能软件做 0°/180°（方案书 §5.2）。
pub const LCD_WIDTH: u16 = 320;
pub const LCD_HEIGHT: u16 = 480;

// ---- LCD QSPI（AXS15231B）----
/// CS。strapping 脚，复位时必须为低，见模块头注释。
pub const LCD_CS: i32 = 45;
pub const LCD_SCLK: i32 = 47;
pub const LCD_DATA0: i32 = 21;
pub const LCD_DATA1: i32 = 48;
pub const LCD_DATA2: i32 = 40;
pub const LCD_DATA3: i32 = 39;
/// TE（撕裂效应）输出。须先发 TEON(0x35) 才有输出；
/// 第一版不用 TE 防撕裂（翻页场景不敏感，方案书 §5.2），仅留常量。
pub const LCD_TE: i32 = 38;
// LCD / 触摸 RST 与 ESP32 EN 同网：屏随主控一起复位，无法独立复位屏，
// 初始化走软件命令；panel_config.reset_gpio_num 必须填 -1。
// Deep Standby 退出需 RESX 脉冲，本板只能靠整机复位产生 → 禁止进
// Deep Standby（见 power 模块）。

// ---- 背光 ----
/// 高有效，LEDC PWM。驱动 AO3402 N-MOS 切 LED 阴极回路，
/// 栅极 10kΩ 下拉：上电默认灭，固件开 PWM 才亮（见 backlight 模块）。
pub const BACKLIGHT: i32 = 1;

// ---- 触摸（AXS15231B 内置 TP，I2C）----
/// 7 位地址 0x3B。
pub const TOUCH_I2C_ADDR: u8 = 0x3B;
/// 注意原理图 ESP 侧上拉短桩的 TP_SCL/TP_SDA 网名标反，
/// LCD 接口脚名正确，按这里的 SDA=4 / SCL=8 接（方案书 §4）。
pub const TOUCH_SDA: i32 = 4;
pub const TOUCH_SCL: i32 = 8;
/// INT：原理图接通至 GPIO3（R17 0Ω），无外部上拉，用内部上拉。
/// 空闲高、触摸时重复负脉冲（约 20~30 次/按压），用下降沿中断，
/// 不要用低电平判定。是否真能唤醒睡眠待实测，状态机分 A/B 两支
/// （方案书 §5.3，见 power 模块）。
pub const TOUCH_INT: i32 = 3;

// ---- TF 卡 SDMMC 1-bit ----
pub const SD_CLK: i32 = 12;
pub const SD_CMD: i32 = 11;
pub const SD_D0: i32 = 13;
/// DAT3/CS 直连 GPIO10：1-bit 模式下必须保持高电平，
/// 否则卡会进 SPI 协议模式。DAT1/DAT2 只有上拉、无 GPIO，无法 4-bit。
pub const SD_D3_CS_HOLD_HIGH: i32 = 10;

// ---- 按键 ----
/// BOOT 键。下载模式与深睡唤醒的坑见模块头注释 / power 模块。
pub const BOOT_BUTTON: i32 = 0;
// RESET 接 EN；KEY 接 IP5306 不接 ESP32，固件读不到也控不了。

// ---- I2S 功放（NS4168，使能被拉死常开）----
/// 静态约 13mA@5V，CTRL/SD_MD 经 1MΩ 拉到 VOUT-BAT，无 GPIO 可控，
/// 固件关不掉——深睡待机被它主导（方案书 §3.1）。常量仅作记录，
/// 阅读器第一版不初始化 I2S，不要顺手把这组脚挪作他用
/// （41/42 还是 JTAG 脚，见模块头）。
pub const AMP_LRCLK: i32 = 2;
pub const AMP_BCLK: i32 = 42;
pub const AMP_DIN: i32 = 41;

// ---- 电池 ADC（假满电，忽略）----
/// GPIO5 经 33kΩ/100kΩ 分压测 BAT 节点；JST 电池座空置时读到的是
/// IP5306 充电目标电压折算的假满电（约 3.16V 并漂移）。
/// **固件必须忽略该 ADC**；无电量计、主板无 VBUS 感测，
/// 电量靠固件估计（reader-core battery），判充满看充放电板
/// 充电指示灯（选购硬要求，见 docs/hardware.md）。
/// 常量仅作记录，不要写读取代码。唯一例外是验收模式
/// （acceptance feature）打印原始值看假满电/饱和，绝不换算
/// 电量、绝不进阅读器路径，见 acceptance 模块头。
pub const BATTERY_ADC_FAKE: i32 = 5;

// ---- UART0（P1 排针，各串 100Ω）----
pub const UART0_TX: i32 = 43;
pub const UART0_RX: i32 = 44;

/// RTC GPIO 范围 GPIO0~21：EXT1 唤醒只能用这组脚。
/// 触摸 INT(3) 与 BOOT(0) 都在范围内；分支 B 外接唤醒键
/// 选 P2 上的 GPIO6/7/9/14 一类，避开 strapping 脚（方案书 §5.3）。
pub const RTC_GPIO_MAX: i32 = 21;
