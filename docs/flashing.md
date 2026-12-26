# 刷写系统指南（JC3248W535C_I_Y / fanqie-mp4）

把固件刷进板子的完整流程。面向本机 Windows 环境：项目在
`E:\m`，ESP 工具链在 `G:\envs`，全插接、零焊接。

> **验证状态（先读）**：硬件尚未购买，本文的刷写流程**未在
> 真机上跑过**。依据分三类，文中逐处标注：
> 【公开资料】Espressif / esp-rs 官方文档（查证日期
> 2026-12-26，链接见文末）；【本项目实测】沙箱与本机
> 编译、QEMU 镜像合并时真实踩过的坑；【未验证】上板后
> 才能确认的预期行为。不要把【未验证】当已验证结论。

## 1. 准备

### 数据线

- 用**能传数据**的 USB 线：USB-A 转 Type-C，或 C-to-C。
  纯充电线没有数据芯，插上只供电、电脑不枚举设备，
  是刷机失败最常见原因。
- 板子 USB-C 的 CC1/CC2 在原理图 V1.0 上未接 5.1kΩ Rd
  【本项目核验，见 hardware.md】：合规 C 口源端（PD
  充电头、部分电脑 C 口）可能不给它开 VBUS。刷机时
  优先用电脑 **USB-A 口 + A-to-C 线**，A 口 VBUS 常开、
  绕过 CC 检测；C-to-C 连电脑不枚举时先换 A 口，
  不要先怀疑板子坏了。新批次疑似已加 CC 下拉，未确认
  前按无 Rd 的保守口径操作（验收见 acceptance.md 第 2 项）。
- 刷机时板子由电脑口供电即可，**先拔掉充放电板接 P1
  的供电线**，避免两个 5V 源并联。全插接薄版供电走
  P1 VIN/GND、板子 Type-C 口平时空闲，刷机/看日志/
  传书直接插电脑，不用拔任何供电插头占口。

### 驱动

ESP32-S3 原生 USB 是 USB-Serial-JTAG 外设，枚举为 CDC
串口【公开资料】：

- Windows 10 及以上联网时驱动自动安装，一般免驱；
  设备管理器里应出现一个 COM 口（名称含
  `USB JTAG/serial debug unit` 或 `USB Serial Device`）。
- Windows 7/8 需手动装驱动（Espressif 提供的
  esp32-usb-jtag 驱动包，或 ESP-IDF Windows 安装器里
  勾选 USB-Serial-JTAG 驱动）；装不上时可用 Zadig 给
  Interface 0 选 `usbser`/`USB Serial (CDC)`、
  Interface 2 选 `WinUSB`【公开资料】。
- 本项目控制台默认走 UART0（P1 排针 GPIO43/44），
  没有切到 USB-Serial-JTAG 控制台【本项目实测，
  sdkconfig.defaults 注释】：所以正常运行时 USB 口
  未必有日志输出，**刷机走 ROM 下载模式的 USB CDC**，
  与应用控制台是两回事，不要因为运行时没串口就判定
  刷机通道坏了。看运行日志可从 P1 接 USB-TTL
  （TXD=GPIO43、RXD=GPIO44，各串 100Ω）。

### espflash

刷写工具用 esp-rs 的 `espflash`（仓库 runner 已按它
配置，见 `firmware/.cargo/config.toml`）：

```powershell
cargo install espflash --locked
espflash --version
```

版本以本机实际装的为准；命令面（`flash` /
`erase-flash` / `monitor` / `--partition-table` /
`--baud` / `--port`）在 espflash 3.x–4.x 文档中一致
【公开资料，docs.rs espflash 4.0.0，2026-12-26 查证】。
若本机 espflash 版本命令报错，先 `espflash flash --help`
对参数，不要改仓库 runner 迁就旧版本，升级 espflash。

### 工具链环境变量（本机固定布局）

每个新 PowerShell 窗口编译/刷机前先设（`build-local.ps1`
已内置，手动跑命令时要自己设）：

```powershell
$env:RUSTUP_HOME = "G:\envs\rustup"
$env:CARGO_HOME  = "G:\envs\cargo"
$env:CARGO_TARGET_DIR = "E:\m\firmware\t"
. G:\envs\export-esp.ps1
```

坑【本项目实测】：

- `G:\envs\export-esp.ps1` 只设 `LIBCLANG_PATH` 与
  `PATH`，不设 `RUSTUP_HOME`/`CARGO_HOME`；漏设会报
  自定义工具链 `esp` 未安装（工具链实际在
  `G:\envs\rustup\toolchains\esp`）。
- 路径长度：esp-idf-sys 对 OUT_DIR 长度有硬上限
  （>88 字符构建失败）。项目放 `E:\m`、target 改名
  `firmware\t` 是为此定的布局，不要把项目挪回长路径，
  也不要把 `CARGO_TARGET_DIR` 指到项目外（构建脚本
  从 target 目录跑 `cargo metadata`，指到项目外会找不到
  `firmware\Cargo.toml`，extra_components 读不到、
  AXS15231B 绑定缺失）。

## 2. 编译

```powershell
powershell -ExecutionPolicy Bypass -File E:\m\tools\build-local.ps1
```

脚本做的事：设环境变量 → `git pull` → `firmware\` 下
`cargo build --release`。选项：`-Clean` 先清缓存
（只在构建异常时用，全量重编数分钟）；`-Qemu` 编
QEMU 冒烟版。

产物（`CARGO_TARGET_DIR=E:\m\firmware\t` 时）：

```
E:\m\firmware\t\xtensa-esp32s3-espidf\release\fanqie-mp4-firmware   (ELF)
E:\m\firmware\t\xtensa-esp32s3-espidf\release\bootloader.bin
```

> ⚠️ **`--features qemu` 绝对不能刷真机**。qemu 版显示
> 走虚拟 RGB 面板、触摸靠串口注入、背光是空操作，
> 真机上虚拟面板驱动会返回 NOT_SUPPORTED【本项目
> 实测，见 qemu.md】。刷真机只用不带 `-Qemu` 编出的
> 产物；两个版本的产物在同一路径互相覆盖，刷之前
> 确认最近一次编译没带 `-Qemu`，拿不准就重编一次
> 普通版再刷。

本机全量编译已实测通过（2026-12-25，约 7 分 50 秒）
【本项目实测】；沙箱编译同样通过。编译通过只证明
代码能构建，不证明能在板子上跑。

## 3. 进下载模式

ESP32-S3 复位时采样 strapping 脚 GPIO0：低电平进 ROM
下载模式，高电平从 Flash 启动应用【公开资料】。
本板 BOOT 键接 GPIO0、RESET 接 EN，手动进下载模式：

1. 板子插电脑（A 口 + A-to-C 线，拔掉电池供电）。
2. **按住 BOOT → 按放 RESET → 松开 BOOT**。
3. 设备管理器确认出现 COM 口；记下 COM 号
   （如 `COM5`）。每次进下载模式 COM 号可能变化，
   刷之前现看，不要用上次的号。

说明：USB-Serial-JTAG 理论上能被 esptool/espflash 经
USB 控制协议自动复位进下载模式【公开资料】，但应用
若占用 USB 引脚或 PHY 被切走就会失效；本项目第一版
不依赖自动进下载，手动 BOOT+RESET 是标准动作，刷
之前先手动进、再跑命令最稳。

常见失败与排查：

| 现象 | 先查 |
|---|---|
| 插线电脑毫无反应 | 线是充电线；或 C-to-C 撞上板子 CC 无 Rd，换 A 口 + A-to-C 线 |
| 有供电（背光/指示灯亮）但无 COM 口 | 没进下载模式（重做 BOOT+RESET 时序）；驱动未装（见 §1）；换电脑口/换线 |
| COM 口在但 espflash 连不上/超时 | 口被串口助手等程序占用，先关；COM 号记错；波特率太高降到 115200（见 §4）；板子供电不足，拔电池供电、直插电脑口不用 Hub |
| 按 BOOT+RESET 仍直接跑应用 | BOOT 没按住就松了 RESET；或 GPIO46 被外接电路拉高破坏下载模式【本项目核验：GPIO46 在 P2 排针，复位时须保持低】，断开 P2 外接线再试 |
| 刷完一直停在下载模式 | 刷完按一次 RESET（不按 BOOT）正常启动；日志出现 `waiting for download` 即仍在下载模式 |

## 4. 刷写命令

在 `E:\m\firmware` 目录下（`partitions.csv` 在此目录）：

```powershell
espflash flash --monitor --chip esp32s3 --flash-size 16mb `
  --partition-table partitions.csv `
  --port COM5 --baud 460800 `
  E:\m\firmware\t\xtensa-esp32s3-espidf\release\fanqie-mp4-firmware
```

- `--port COM5` 换成设备管理器里现看的 COM 号；
  不写 `--port` 时 espflash 会列出/自动选口，多设备
  时容易选错，建议显式写。
- `--baud 460800` 是刷写波特率；线长/不稳时降
  `115200`，稳了可试 `921600`。监视器波特率与
  刷写波特率无关，`--monitor` 默认按固件控制台走。
- `--monitor` 刷完自动进串口监视，`Ctrl+C` 退出。
  不想监视就去掉该参数，刷完手动按 RESET。
- 也可以在 `firmware\` 下 `cargo run --release`：
  `.cargo/config.toml` 的 runner 已配好
  `espflash flash --monitor --chip esp32s3
  --flash-size 16mb --partition-table partitions.csv`
  【本项目实测配置】，但它会先重新编译，且端口靠
  espflash 自动选；正式刷机推荐上面的显式命令。

### 为什么必须带 `--partition-table partitions.csv`

本项目分区表是自定义的（`firmware/partitions.csv`），
且**没有**在 `sdkconfig.defaults` 里声明
`CONFIG_PARTITION_TABLE_CUSTOM*`——声明了 IDF 会去
esp-idf-sys 的 out 目录找表导致构建失败【本项目
实测，2026-12-24】。所以分区表靠刷写时 espflash
显式传：

- espflash 把 `partitions.csv` 转成二进制表刷到
  **0x8000**（ESP-IDF 分区表固定偏移）；
- 表内布局：`nvs` 0x9000 起 24KB、`otadata`
  0xf000、`phy_init` 0x11000、**`factory` app
  0x20000 起 8MB**、`assets` 0x820000 预留；
- 不带 `--partition-table` 时 espflash 用默认表
  （factory 在 0x10000），bootloader 按默认表找 app
  会找不到/找错，表现为重启循环。QEMU 合并镜像时
  同一个坑已实测：用 esp-idf-sys 产物里的 IDF 默认
  `partition-table.bin` 直接合并，bootloader 找不到
  app、重启循环【本项目实测，见 qemu.md】。

### 只刷 app 与全量刷的区别

`espflash flash` 一条命令实际写三样：bootloader
（0x0）、分区表（0x8000）、app（factory 分区
0x20000）。日常升级就用它，NVS 等数据分区不动。

- **升级保留数据**：书签、PIN、Wi-Fi 凭据、设置都
  在 NVS 分区（0x9000），`espflash flash` 不擦
  NVS，升级后保留。前提是分区表没变；改了
  `partitions.csv` 布局后旧 NVS 可能对不上，按
  重置处理。
- **重置/救砖全量擦**：

  ```powershell
  espflash erase-flash --chip esp32s3 --port COM5
  ```

  > ⚠️ `erase-flash` 擦**整片 Flash**：固件、NVS
  > （书签/PIN/Wi-Fi 凭据/设置）、assets 全没，
  > 擦完必须重新 `espflash flash` 全量刷回，
  > 否则板子只有 ROM 下载模式。只在救砖、换分区表、
  > 彻底重置时用，日常升级不要碰。
- 只想清数据保留固件时可用
  `espflash erase-parts --partition-table partitions.csv nvs`
  只擦 NVS 分区（命令面见 espflash 文档【公开资料】，
  本项目未实测，擦前确认分区名无误）。

## 5. 首次上电预期

刷完按 RESET（不按 BOOT）正常启动，看串口日志
（`--monitor` 或 P1 UART0 接 USB-TTL）。预期关键行
【未验证：QEMU 冒烟中同固件出现过对应行，真机
时序/外设行以实测为准】：

```
ESP-ROM:esp32s3-20210327
boot: ESP-IDF v5.4.3 2nd stage bootloader
esp_psram: Found 8MB PSRAM device
fanqie-mp4 firmware <版本> starting (JC3248W535C_I_Y, 320x480)
ready: screen=... reading=... backlight=5%
```

> ⚠️ **当前预期黑屏，不要误判刷坏**。AXS15231B 的
> Guition 板级 init 表还没提取，固件里是 TODO 空
> 占位、回退组件默认表，而默认表同板实测黑屏
> 【本项目核验，firmware/src/display.rs 模块头】。
> 首次上电的判定标准是**串口日志走到 `ready:`**，
> 不是屏幕亮。下一步是提取厂家 demo 的板级 init 表
> 填入 `GUITION_INIT_CMDS` 后重刷，屏幕才预期点亮；
> 在此之前反复刷机不会让屏幕亮。

日志走到 `ready:` 后，按
[acceptance.md](acceptance.md) 顺序验收（供电链 →
批次差异 → 触摸 INT → 充放电板小电流不断电 → 电流 → …），
背光/触摸/TF 的功能验证排在供电与 INT 之后，
不要跳项。init 表填好后补验：背光 PWM 档位、
触摸坐标与 INT 脉冲、TF 卡挂载读字库。

## 6. 救砖

ROM 下载模式在芯片 ROM 里，应用刷坏、黑屏、循环
重启都进得去【公开资料】，一般刷不死：

1. 拔电池供电，A 口 + A-to-C 线插电脑。
2. 按住 BOOT → 按放 RESET → 松开 BOOT，确认 COM 口。
3. 先试直接重刷 §4 命令（覆盖 bootloader/分区表/app）。
4. 仍循环重启或分区表改过：`espflash erase-flash`
   全擦（警告见 §4，数据全丢），再 §4 全量刷。
5. 刷完按 RESET，看日志是否走到 `ready:`。
6. 还不行：换线、换电脑口、降波特率 115200、
   断开 P2/P1 外接线（尤其 GPIO46 拉高）、确认
   刷的不是 qemu 版产物、确认 `--partition-table`
   带了且在 `firmware\` 目录下跑。

USB-OTG / MSC 烧录窗口：ESP32-S3 的 USB-Serial-JTAG
与 USB-OTG 共用内部 PHY【公开资料】。将来固件启用
TinyUSB MSC 传书后，运行期 USB 口会被 MSC 占用，
自动进下载与 USB 串口日志都会消失；设计口径是
按键进入/退出 MSC、开机留烧录窗口【本项目设计，
见方案书 §5.5 与 firmware/src/storage.rs 模块头】。届时刷机仍靠手动
BOOT+RESET 进 ROM 下载模式，不受应用影响；切记
**不要烧 `usb_phy_sel` eFuse** 把 PHY 永久切给
OTG，那会让 USB-Serial-JTAG 下载通道永久失效。

## 7. 来源与验证边界

公开资料（2026-12-26 查证）：

- Espressif ESP-IoT-Solution：USB-Serial-JTAG 外设
  介绍（Windows 驱动、自动/手动进下载模式）：
  https://docs.espressif.com/projects/esp-iot-solution/en/latest/usb/usb_overview/usb_serial_jtag.html
- Espressif ESP-IDF 编程指南：USB OTG Console
  （ROM 下载模式、GPIO0 strapping、PHY 共用、
  `usb_phy_sel` eFuse）：
  https://docs.espressif.com/projects/esp-idf/en/v5.1.4/esp32s3/api-guides/usb-otg-console.html
- espflash 文档（命令面、`--partition-table`、
  `erase-flash`/`erase-parts`、波特率）：
  https://docs.rs/crate/espflash/4.0.0

本项目实测（沙箱/本机）：工具链环境变量与路径长度
坑、编译通过与产物路径、QEMU 镜像合并时分区表
默认表导致重启循环、qemu 版产物不可刷真机、
sdkconfig 不声明自定义分区表的原因。

未上板未验证：真机枚举 COM 口与驱动表现、手动
下载模式时序、espflash 实际刷写与波特率上限、
首次上电日志行、init 表填入后点亮、背光/触摸/TF
功能、MSC 占用 PHY 的实际表现。到货按
[acceptance.md](acceptance.md) 逐项实测后回填本文。
