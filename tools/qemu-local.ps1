# Maicy 本机 QEMU 冒烟（Windows PowerShell）
# 前提：项目 E:\m、工具链 G:\envs、QEMU 解压在 G:\envs\qemu
#   下载：https://github.com/espressif/qemu/releases/tag/esp-develop-9.2.2-20261109
#   文件：qemu-xtensa-softmmu-esp_develop_9.2.2_20261109-x86_64-w64-mingw32.tar.xz
#   解压后保证 G:\envs\qemu\qemu-system-xtensa.exe 存在（路径不同改下面 $Qemu）
# 用法：powershell -ExecutionPolicy Bypass -File E:\m\tools\qemu-local.ps1 [-SkipBuild]
# 串口注入：n 下一页 / p 上一页 / m 设置 / t x y 点按 / help
param([switch]$SkipBuild)

$ErrorActionPreference = "Stop"
$Qemu = "G:\envs\qemu\qemu-system-xtensa.exe"
$Flash = "E:\m\firmware\t\fanqie-qemu-flash.bin"

if (-not $SkipBuild) {
    & E:\m\tools\build-local.ps1 -Qemu
}

$env:RUSTUP_HOME = "G:\envs\rustup"
$env:CARGO_HOME = "G:\envs\cargo"
$env:CARGO_TARGET_DIR = "E:\m\firmware\t"
. G:\envs\export-esp.ps1
Set-Location E:\m\firmware

# esptool（没装先 pip install esptool）
python -m esptool --chip esp32s3 elf2image --flash-mode dio --flash-freq 80m --flash-size 16MB `
    -o E:\m\firmware\t\fanqie-qemu-app.bin E:\m\firmware\t\xtensa-esp32s3-espidf\release\fanqie-mp4-firmware
# 分区表必须用仓库 partitions.csv 生成（见 docs/qemu.md）
$IdfPython = Get-ChildItem .embuild\espressif\python_env -Directory | Select-Object -First 1
& "$($IdfPython.FullName)\Scripts\python.exe" `
    .embuild\espressif\esp-idf\v5.4.3\components\partition_table\gen_esp32part.py `
    partitions.csv E:\m\firmware\t\fanqie-partition-table.bin
python -m esptool --chip esp32s3 merge-bin -o $Flash `
    --flash-mode dio --flash-freq 80m --flash-size 16MB `
    0x0 E:\m\firmware\t\xtensa-esp32s3-espidf\release\bootloader.bin `
    0x8000 E:\m\firmware\t\fanqie-partition-table.bin `
    0x20000 E:\m\firmware\t\fanqie-qemu-app.bin
# pad 到 16MB
$bytes = [IO.File]::ReadAllBytes($Flash)
if ($bytes.Length -lt 16MB) {
    $padded = New-Object byte[] (16MB)
    [Array]::Copy($bytes, $padded, $bytes.Length)
    for ($i = $bytes.Length; $i -lt 16MB; $i++) { $padded[$i] = 0xFF }
    [IO.File]::WriteAllBytes($Flash, $padded)
}

$Rom = @("G:\envs\qemu\share\qemu\esp32s3_rev0_rom.bin",
         "G:\envs\qemu\qemu\share\qemu\esp32s3_rev0_rom.bin") |
       Where-Object { Test-Path $_ } | Select-Object -First 1
if (-not $Rom) { throw "找不到 esp32s3_rev0_rom.bin，检查 G:\envs\qemu 解压结构" }
& $Qemu -machine esp32s3 -m 8M -bios $Rom `
    -global driver=ssi_psram,property=is_octal,value=true `
    -drive file=$Flash,if=mtd,format=raw `
    -serial stdio -display sdl -nic none
