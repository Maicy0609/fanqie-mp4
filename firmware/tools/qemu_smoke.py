#!/usr/bin/env python3
"""QEMU 冒烟驱动：串口日志 + 注入命令 + monitor screendump。

用法见 docs/qemu.md。环境变量：
  QEMU_BIN       qemu-system-xtensa 路径（默认 ~/workspace/tools/qemu-esp/qemu/bin/）
  QEMU_FLASH     合并好的 16MB flash 镜像（默认 /tmp/fanqie-qemu-flash.bin）
  QEMU_SHOT_DIR  截图输出目录（默认 /tmp）
串口命令序列写死为冒烟演示：等 ready（默认无 PIN 直达主屏）
-> 截图 -> 点「电子书」进书架 -> 点「阅读」进阅读页 -> n 翻页
-> m 回书架 -> 点「设置」进设置页 -> help。改序列直接改本
文件底部。注意 flash 镜像若已设 PIN，开机先落锁屏，本序列
坐标不适用（先输 PIN 或换新镜像）。
"""
import os, socket, subprocess, sys, time

QEMU = os.environ.get("QEMU_BIN", os.path.expanduser("~/workspace/tools/qemu-esp/qemu/bin/qemu-system-xtensa"))
FLASH = os.environ.get("QEMU_FLASH", "/tmp/fanqie-qemu-flash.bin")
SHOT_DIR = os.environ.get("QEMU_SHOT_DIR", "/tmp")
ENV = dict(os.environ, SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy", LD_LIBRARY_PATH=os.path.expanduser(
    "~/workspace/tools/qemu-esp/libslirp/usr/lib/x86_64-linux-gnu"))
SER, MON = "/tmp/qemu-serial.sock", "/tmp/qemu-mon.sock"
for p in (SER, MON):
    try: os.unlink(p)
    except FileNotFoundError: pass

proc = subprocess.Popen([
    QEMU, "-machine", "esp32s3", "-m", "8M",
    "-global", "driver=ssi_psram,property=is_octal,value=true",
    "-drive", f"file={FLASH},if=mtd,format=raw",
    "-serial", f"unix:{SER},server,nowait",
    "-monitor", f"unix:{MON},server,nowait",
    "-display", "sdl",
    "-nic", "none",
], env=ENV, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)

def connect(path, timeout=30):
    t0 = time.time()
    while time.time() - t0 < timeout:
        try:
            s = socket.socket(socket.AF_UNIX); s.connect(path); return s
        except OSError:
            time.sleep(0.2)
    raise RuntimeError(f"connect {path} timeout")

ser = connect(SER); ser.settimeout(0.5)
log = b""
def drain(secs):
    global log
    t0 = time.time()
    while time.time() - t0 < secs:
        try:
            d = ser.recv(65536)
            if d: log += d
        except socket.timeout:
            pass

def wait_for(marker, timeout=60):
    t0 = time.time()
    while time.time() - t0 < timeout:
        drain(0.5)
        if marker.encode() in log:
            return True
        if proc.poll() is not None:
            return False
    return False

def screendump(name):
    mon = connect(MON, 10); mon.settimeout(2)
    try: mon.recv(65536)
    except socket.timeout: pass
    mon.sendall(f"screendump {name}\n".encode())
    time.sleep(1.5)
    try: print("monitor:", mon.recv(65536).decode(errors="replace").strip()[-200:])
    except socket.timeout: pass
    mon.close()

ok = wait_for("ready:", 90)
print("READY" if ok else "NO-READY", "qemu alive:", proc.poll() is None)
drain(2)
screendump(os.path.join(SHOT_DIR, "qemu-shot1-home.ppm"))

# 主屏点「电子书」格 (84,164) -> 书架
ser.sendall(b"t 84 164\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot2-shelf.ppm"))
# 书架点「阅读」键 (160,64) -> 阅读页，再 n 翻页
ser.sendall(b"t 160 64\n"); drain(3)
ser.sendall(b"n\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot3-reading.ppm"))
# 中间热区 m -> 回书架；点「设置」键 (224,64) -> 设置页
ser.sendall(b"m\n"); drain(3)
ser.sendall(b"t 224 64\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot4-settings.ppm"))
ser.sendall(b"help\n"); drain(2)

open("/tmp/qemu-serial.log", "wb").write(log)
print(log.decode(errors="replace"))
proc.terminate()
try: proc.wait(timeout=5)
except subprocess.TimeoutExpired: proc.kill()
print("qemu stdout:", (proc.stdout.read() or "")[-500:])
