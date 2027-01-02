#!/usr/bin/env python3
"""QEMU 冒烟驱动：串口日志 + 注入命令 + monitor screendump。

用法见 docs/qemu.md。环境变量：
  QEMU_BIN       qemu-system-xtensa 路径（默认 ~/workspace/tools/qemu-esp/qemu/bin/）
  QEMU_FLASH     合并好的 16MB flash 镜像（默认 /tmp/fanqie-qemu-flash.bin）
  QEMU_SHOT_DIR  截图输出目录（默认 /tmp）
串口命令序列写死为冒烟演示：等 ready（默认无 PIN 直达主屏）
-> 截图 -> 点「电子书」进书架 -> 点第一本书进阅读页 ->
n 翻页 -> n 跨章进下一章 -> m 回书架 -> 点「设置」进设置页
-> help。改序列直接改本文件底部。注意 flash 镜像若已设 PIN，
开机先落锁屏，本序列坐标不适用（先输 PIN 或换新镜像）；
若已有书签，点第一本会回到书签章/页而非第一章第一页，
跨章那步的落点随之不同（要可重复结果就换新镜像）。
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

# 主屏点「电子书」格中心 (84,166)（140×140 磁贴）-> 书架
ser.sendall(b"t 84 166\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot2-shelf.ppm"))
# 切「在线书」页 (236,64) 截图，再切回「本地书」(84,64)
ser.sendall(b"t 236 64\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot2b-shelf-online.ppm"))
ser.sendall(b"t 84 64\n"); drain(3)
# 点本地书第一行 (160,198)（mock 本地书）-> 阅读页第 1 章第 1 页
ser.sendall(b"t 160 198\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot3-reading.ppm"))
# n 翻页 -> 本章第 2 页；再 n 章末翻页 -> 下一章第 1 页
ser.sendall(b"n\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot4-nextpage.ppm"))
ser.sendall(b"n\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot5-nextchapter.ppm"))
# 中间热区 m -> 阅读菜单 overlay 截图；点「目录」(160,204)
# -> 目录列表；点「返回书架」(268,64) -> 书架；
# 点「设置」键 (262,122)（书架本地页）-> 设置页
ser.sendall(b"m\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot6-reading-menu.ppm"))
ser.sendall(b"t 160 204\n"); drain(3)
ser.sendall(b"t 268 64\n"); drain(3)
ser.sendall(b"t 262 122\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot6-settings.ppm"))
# 设置底栏「返回书架」(262,448) -> 书架；统一返回键 (44,18) -> 主屏；
# 主屏「电源」(160,428) -> 电源菜单截图；「返回主屏」(160,344) 回主屏
ser.sendall(b"t 262 448\n"); drain(3)
ser.sendall(b"t 44 18\n"); drain(3)
ser.sendall(b"t 160 428\n"); drain(3)
screendump(os.path.join(SHOT_DIR, "qemu-shot7-power.ppm"))
ser.sendall(b"t 160 344\n"); drain(3)
ser.sendall(b"help\n"); drain(2)

open("/tmp/qemu-serial.log", "wb").write(log)
print(log.decode(errors="replace"))
proc.terminate()
try: proc.wait(timeout=5)
except subprocess.TimeoutExpired: proc.kill()
print("qemu stdout:", (proc.stdout.read() or "")[-500:])
