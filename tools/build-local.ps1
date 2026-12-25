# Maicy 本机一键编译（Windows PowerShell）
# 前提：项目在 E:\m，ESP 工具链在 G:\envs（rustup/cargo/export-esp.ps1）
# 用法：powershell -ExecutionPolicy Bypass -File E:\m\tools\build-local.ps1 [-Clean] [-Qemu]
param(
    [switch]$Clean,
    [switch]$Qemu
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
if ($Qemu) {
    cargo build --release --features qemu
} else {
    cargo build --release
}
