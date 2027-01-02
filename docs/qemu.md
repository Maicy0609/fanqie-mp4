# QEMU 轻量冒烟

Espressif QEMU fork 的 `esp32s3` machine 跑真固件：CPU/Flash/PSRAM/
UART/NVS 是真的，板级外设没有模型。定位是**固件冒烟机**——上板前
暴露启动链、NVS 持久化、状态机与 UI 渲染路径的问题；硬件验收
（docs/acceptance.md）一件都替代不了。

2026-12-25 沙箱实测跑通：固件启动到 `ready:`、虚拟 RGB 面板
320×480 渲染书架/阅读页与设置页、串口注入点按开书/翻页/跨章。

## 搭建（沙箱，无 sudo）

1. 下载 espressif/qemu 预编译包（实测
   `esp-develop-9.2.2-20261109`，QEMU 9.2.2）：

   ```sh
   mkdir -p ~/workspace/tools/qemu-esp && cd ~/workspace/tools/qemu-esp
   gh release download esp-develop-9.2.2-20261109 --repo espressif/qemu \
     --pattern 'qemu-xtensa-softmmu-esp_develop_9.2.2_20261109-x86_64-linux-gnu.tar.xz' \
     --pattern 'qemu-esp_develop_9.2.2_20261109-checksum.sha256'
   sha256sum -c qemu-esp_develop_9.2.2_20261109-checksum.sha256  # 核对对应行 OK
   tar -xf qemu-xtensa-softmmu-esp_develop_9.2.2_20261109-x86_64-linux-gnu.tar.xz
   ```

2. 缺 `libslirp.so.0` 时（沙箱实测缺）：下 Ubuntu noble 的
   `libslirp0` .deb 解包，不装系统：

   ```sh
   curl -fsSL -o libslirp0.deb \
     http://archive.ubuntu.com/ubuntu/pool/main/libs/libslirp/libslirp0_4.7.0-1ubuntu3.1_amd64.deb
   dpkg-deb -x libslirp0.deb libslirp
   export LD_LIBRARY_PATH=$PWD/libslirp/usr/lib/x86_64-linux-gnu
   ./qemu/bin/qemu-system-xtensa --version
   ./qemu/bin/qemu-system-xtensa -machine help | grep esp32s3
   ```

3. esptool（合并镜像用，沙箱未预装）：

   ```sh
   python3 -m pip install --target /tmp/esptool-pkg esptool
   export PYTHONPATH=/tmp/esptool-pkg
   ```

## 编译与合并镜像

```sh
export PATH=$HOME/.cargo/bin:$PATH
source ~/export-esp.sh
cd firmware
IDF_PYTHON_CHECK_CONSTRAINTS=no cargo build --release --features qemu

# 分区表必须用仓库 partitions.csv 生成：esp-idf-sys 构建产物里的
# partition-table.bin 是 IDF 默认表（factory@0x10000），直接用会
# 让 bootloader 找不到 app（实测重启循环）。
.embuild/espressif/python_env/idf5.4_py3.12_env/bin/python \
  .embuild/espressif/esp-idf/v5.4.3/components/partition_table/gen_esp32part.py \
  partitions.csv /tmp/fanqie-partition-table.bin

python3 -m esptool --chip esp32s3 elf2image --flash-mode dio \
  --flash-freq 80m --flash-size 16MB -o /tmp/fanqie-qemu-app.bin \
  target/xtensa-esp32s3-espidf/release/fanqie-mp4-firmware
python3 -m esptool --chip esp32s3 merge-bin -o /tmp/fanqie-qemu-flash.bin \
  --flash-mode dio --flash-freq 80m --flash-size 16MB \
  0x0 target/xtensa-esp32s3-espidf/release/bootloader.bin \
  0x8000 /tmp/fanqie-partition-table.bin \
  0x20000 /tmp/fanqie-qemu-app.bin
python3 -c "
d=open('/tmp/fanqie-qemu-flash.bin','rb').read()
open('/tmp/fanqie-qemu-flash.bin','wb').write(d+b'\xff'*(16*1024*1024-len(d)))"
```

## 运行与截图

```sh
python3 firmware/tools/qemu_smoke.py
```

脚本做的事：起 QEMU（`-machine esp32s3 -m 8M` 八线 PSRAM、
flash 镜像挂 mtd、UART0 与 monitor 走 unix socket、图形走
SDL dummy 驱动——该预编译包只有 none/sdl 两种 display 后端，
没有 VNC），等串口出现 `ready:`（默认无 PIN 开机直达主屏），
用 monitor `screendump` 截 PPM，再串口注入 `t 84 166`
（主屏点「电子书」进书架）、`t 160 198`（点书架本地书第一本
进阅读页）、`n`（翻页）、`n`（章末翻页进下一章）、
`m`（进目录列表）、`t 268 64`（目录「返回书架」）、
`t 262 122`（点「设置」进设置页，书架本地页坐标）、
`help`，逐步截图，串口日志存
`/tmp/qemu-serial.log`。PPM 转 PNG 用 PIL 一行即可。
镜像已设 PIN 时开机先落锁屏、已有书签时点第一本回书签
章/页，序列落点随之不同，要可重复结果就换新镜像。

手动跑（交互看日志）：

```sh
SDL_VIDEODRIVER=dummy qemu-system-xtensa -machine esp32s3 -m 8M \
  -global driver=ssi_psram,property=is_octal,value=true \
  -drive file=/tmp/fanqie-qemu-flash.bin,if=mtd,format=raw \
  -serial stdio -display sdl -nic none
```

验收模式也可叠加模拟：`--features acceptance,qemu` 构建 +
同一合并镜像流程，驱动脚本 `firmware/tools/qemu_acceptance.py`
（串口菜单/help/status、n/p/m/t 注入模拟 INT 边沿计数、
背光循环、light/deep stub、逐步截图；环境变量同冒烟脚本，
`QEMU_FLASH` 默认 `/tmp/fanqie-qemu-acceptance-flash.bin`）。
ADC/睡眠/INT 数值全是 stub，只验菜单与计数逻辑，硬件验收
口径见 [acceptance.md](acceptance.md)。

## stub 清单（`--features qemu`）

| 部件 | QEMU 做法 | 原因 |
|---|---|---|
| 显示 | `espressif/esp_lcd_qemu_rgb` 1.0.2 虚拟 RGB 面板 320×480 RGB565；flush 拷进组件专用帧缓冲再 refresh | GP-SPI 无模型；PSRAM 帧缓冲指针设备模型读不到（实测全黑），必须用专用帧缓冲 |
| 触摸 | 串口注入合成点按（`n`/`p`/`m`/`t x y`/`help`），喂 main 现有分发；注入是离散点按队列、无「按住」状态，main 的等抬起轮询在 qemu feature 下跳过，排队点按逐个处理不丢 | I2C/INT 无模型；ESP-IDF 默认 stdin 不接 UART 驱动，stub 里装 UART0 驱动并切 VFS stdin |
| 背光 | 空操作记百分比 | LEDC 在 esp32s3 machine 无模型 |
| SD 卡 | 跳过挂载，书架与章节走 mock 注入（注明 mock、未落盘） | SDMMC 新版刚加、成熟度未验证；冒烟不依赖它 |
| Wi-Fi | 不构造 WifiService，Wi-Fi 屏渲染走 None 分支 | 无射频模型 |
| BOOT 键 | 不读 | GPIO 浅模型且 GPIO0 恒低，实测开机误翻一页 |
| 睡眠 | 本就默认关 | 无睡眠/唤醒模型，分支 A/B 测不了 |

`esp_lcd_qemu_rgb` 组件常驻 IDF 构建（extra_components 不能按
cargo feature 条件声明），真机固件不调用、链接器 GC；默认
feature 构建不受影响。qemu feature **不要烧真机**：虚拟面板
驱动在真机上会返回 NOT_SUPPORTED（组件有 QEMU 魔数检查），
且触摸/背光都是假的。

## 能测 / 不能测

能测：bootloader→分区表→app 启动链、NVS 书签/设置持久化
（flash 镜像文件重启保留）、PSRAM 分配与帧缓冲、FreeRTOS
任务、状态机与 UI 渲染路径（占位色块阶段）、串口注入的
点按分发。

不能测：AXS15231B init 表与 QSPI 时序、触摸与 INT 唤醒、
light/deep sleep 电流、背光 PWM、SD 卡电气、Wi-Fi 射频、
IP5306 供电链。验收清单仍须真机逐项过。

## 已知现象（实测，非 bug）

- `MSPI Timing: tuning fail, best point is fallen back to index 5`
  后 PSRAM 8MB 正常识别、内存测试 OK。
- app version 显示 `c4865c5-dirty` 一类 git 描述，正常。
- 截图在字体子集落地前只有占位色块、无文字，与固件当前
  渲染状态一致，不是 QEMU 丢字。

## 指针辅助（本机 Windows）

`tools/qemu-pointer.py`：透明置顶覆盖窗画十字指针+坐标读数，
方向键移动（Shift 加速 32px、Ctrl 微调 1px、普通 8px），
空格按当前坐标发送点击，`n`/`p`/`m` 透传，`[ ]` 缩放覆盖窗
（锁 320:480），Esc 退出；鼠标点覆盖窗指针跳到该处，拖标题条
把覆盖窗对齐 QEMU SDL 窗口画面区。

```powershell
powershell -ExecutionPolicy Bypass -File E:\m\tools\qemu-local.ps1 -Pointer
```

`-Pointer` 时 QEMU 串口改 `-serial tcp:127.0.0.1:5555,server,nowait`，
脚本 socket 连上发 `t x y\n`（坐标按覆盖窗内相对位置换算
320×480 并 clamp），串口日志打印到脚本控制台；不带 `-Pointer`
默认 stdio 不变。坐标换算/按键逻辑 `python tools/qemu-pointer.py
--selftest` 无 GUI 自检（17 项）。覆盖窗透明靠 Windows
`-transparentcolor`，沙箱无显示器未验 GUI，待本机实测对齐手感。
