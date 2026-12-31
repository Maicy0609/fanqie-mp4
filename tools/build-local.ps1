# Maicy 本机一键编译（Windows PowerShell）
# 前提：项目在 E:\m，ESP 工具链在 G:\envs（rustup/cargo/export-esp.ps1）
# 用法：powershell -ExecutionPolicy Bypass -File E:\m\tools\build-local.ps1 [-Clean] [-Qemu] [-Acceptance] [-BoardJc4832]
# 验收扫描（docs/acceptance.md 第 0 项）：-Acceptance -BoardJc4832 两个都要带，
# 不带 BoardJc4832 引脚是旧板的，I2C 扫描结论无意义。
param(
    [switch]$Clean,
    [switch]$Qemu,
    [switch]$Acceptance,
    [switch]$BoardJc4832
)

$ErrorActionPreference = "Stop"

$env:RUSTUP_HOME = "G:\envs\rustup"
$env:CARGO_HOME = "G:\envs\cargo"
$env:CARGO_TARGET_DIR = "E:\m\firmware\t"
. G:\envs\export-esp.ps1

Set-Location E:\m
git pull
Set-Location firmware

if ($Clean) { cargo clean }
$features = @()
if ($Qemu) { $features += "qemu" }
if ($Acceptance) { $features += "acceptance" }
if ($BoardJc4832) { $features += "board-jc4832" }
if ($features.Count -gt 0) {
    cargo build --release --features ($features -join ",")
} else {
    cargo build --release
}
