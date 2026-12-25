# Maicy 本机 QEMU 冒烟（Windows PowerShell）
# 前提：项目 E:\m、工具链 G:\envs、QEMU 解压在 G:\envs\qemu
#   下载：https://github.com/espressif/qemu/releases/tag/esp-develop-9.2.2-20261109
#   文件：qemu-xtensa-softmmu-esp_develop_9.2.2_20261109-x86_64-w64-mingw32.tar.xz
#   解压后保证 G:\envs\qemu\qemu-system-xtensa.exe 存在（路径不同改下面 $Qemu）
# 用法：powershell -ExecutionPolicy Bypass -File E:\m\tools\qemu-local.ps1 [-SkipBuild] [-Pointer]
# -Pointer：串口改 TCP 5555 并拉起 tools\qemu-pointer.py 覆盖窗（方向键+空格点击）
# 串口注入：n 下一页 / p 上一页 / m 设置 / t x y 点按 / help
param([switch]$SkipBuild, [switch]$Pointer)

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

if ($Pointer) {
    $qemu = Start-Process $Qemu -PassThru -ArgumentList @(
        "-machine", "esp32s3", "-m", "8M", "-L", "G:\envs\qemu\share\qemu",
        "-global", "driver=ssi_psram,property=is_octal,value=true",
        "-drive", "file=$Flash,if=mtd,format=raw",
        "-serial", "tcp:127.0.0.1:5555,server,nowait",
        "-display", "sdl", "-nic", "none")
    Start-Sleep -Seconds 2
    python E:\m\tools\qemu-pointer.py --port 5555
    if (-not $qemu.HasExited) { Stop-Process -Id $qemu.Id }
} else {
    & $Qemu -machine esp32s3 -m 8M -L G:\envs\qemu\share\qemu `
        -global driver=ssi_psram,property=is_octal,value=true `
        -drive file=$Flash,if=mtd,format=raw `
        -serial stdio -display sdl -nic none
}
