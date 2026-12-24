# Maicy 本机一键编译（Windows PowerShell）
# 前提：项目在 E:\0\fanqie-mp4，ESP 工具链在 G:\envs（rustup/cargo/export-esp.ps1）
# 用法：powershell -ExecutionPolicy Bypass -File E:\0\fanqie-mp4\tools\build-local.ps1 [-Clean] [-Qemu]
param(
    [switch]$Clean,
    [switch]$Qemu
)

$ErrorActionPreference = "Stop"

$env:RUSTUP_HOME = "G:\envs\rustup"
$env:CARGO_HOME = "G:\envs\cargo"
# esp-idf-sys 要求输出目录路径短，target 放 E:\t
$env:CARGO_TARGET_DIR = "E:\t"
. G:\envs\export-esp.ps1

Set-Location E:\0\fanqie-mp4
git pull
Set-Location firmware

if ($Clean) { cargo clean }
if ($Qemu) {
    cargo build --release --features qemu
} else {
    cargo build --release
}
