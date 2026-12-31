#!/usr/bin/env python3
"""QEMU 验收模式驱动：串口菜单 + 注入计数 + monitor screendump。

配合 `--features acceptance,qemu` 构建的镜像（合并方法见
docs/qemu.md），验证验收菜单/计数/状态切换逻辑。数值全是
stub（ADC/睡眠/INT 均为模拟），不能当硬件证据，见
docs/acceptance.md。环境变量同 qemu_smoke.py：
  QEMU_BIN       qemu-system-xtensa 路径
  QEMU_FLASH     合并好的 16MB flash 镜像
  QEMU_SHOT_DIR  截图输出目录（默认 /tmp）
  QEMU_LOG       串口日志输出（默认 /tmp/qemu-acceptance-serial.log）
序列：等 ACCEPTANCE MODE 横幅 -> 截图 -> help/status ->
n/p/m/t 注入（模拟 INT 边沿 1..4）-> 截图 -> int/bl 50/
bl cycle/bl stop -> 截图 -> state off/read -> light/deep
stub -> mark/status/adc -> 截图。任一步日志缺失在结尾
汇总 MISSING 并以非零码退出，方便门禁脚本判定。
"""
import os, socket, subprocess, sys, time

QEMU = os.environ.get("QEMU_BIN", os.path.expanduser("~/workspace/tools/qemu-esp/qemu/bin/qemu-system-xtensa"))
FLASH = os.environ.get("QEMU_FLASH", "/tmp/fanqie-qemu-acceptance-flash.bin")
SHOT_DIR = os.environ.get("QEMU_SHOT_DIR", "/tmp")
LOG_PATH = os.environ.get("QEMU_LOG", "/tmp/qemu-acceptance-serial.log")
ENV = dict(os.environ, SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy", LD_LIBRARY_PATH=os.path.expanduser(
    "~/workspace/tools/qemu-esp/libslirp/usr/lib/x86_64-linux-gnu"))
SER, MON = "/tmp/qemu-acceptance-serial.sock", "/tmp/qemu-acceptance-mon.sock"
for p in (SER, MON):
    try: os.unlink(p)
    except FileNotFoundError: pass
os.makedirs(SHOT_DIR, exist_ok=True)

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

def wait_for(marker, timeout=90):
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
    mon.sendall(f"screendump {os.path.join(SHOT_DIR, name)}\n".encode())
    time.sleep(1.5)
    try: mon.recv(65536)
    except socket.timeout: pass
    mon.close()
    print("shot:", name)

def cmd(text, wait=2.0):
    print("cmd:", text)
    ser.sendall((text + "\n").encode())
    drain(wait)

checks = []
def check(marker):
    ok = marker.encode() in log
    checks.append((marker, ok))
    print(("OK  " if ok else "MISS"), marker)

ok = wait_for("ACCEPTANCE MODE", 90)
print("BANNER" if ok else "NO-BANNER", "qemu alive:", proc.poll() is None)
drain(3)
screendump("accept-shot1-boot.ppm")

cmd("help", 2)
cmd("status", 2)
cmd("i2cscan", 2)  # QEMU 无 I2C 模型，应回 stub 说明不崩
# 注入点按：模拟 INT 边沿应逐个累加 1..4
cmd("n", 1.5); cmd("p", 1.5); cmd("m", 1.5); cmd("t 100 200", 2)
screendump("accept-shot2-taps.ppm")
cmd("int", 2)
cmd("bl 50", 2)
cmd("bl cycle", 7)   # 0% 起步，3s 一档，至少走两档
cmd("bl stop", 2)
screendump("accept-shot3-backlight.ppm")
cmd("state off", 2)
cmd("state read", 2)
cmd("light 5 int", 5)  # stub 模拟延时上限 3s
cmd("deep 5 int", 5)
cmd("mark qemu-acceptance-done", 2)
cmd("adc on", 3)
cmd("status", 2)
screendump("accept-shot4-final.ppm")

for marker in [
    "ACCEPTANCE MODE",
    "boot: reset_reason=",
    "boot: boot_count=",
    "accept commands",
    "accept i2cscan: QEMU stub",
    "accept ready:",
    "accept tap simulated: x=280 y=240",
    "int_edges=4 (simulated)",
    "accept int: edges=4",
    "accept bl: 50%",
    "accept bl cycle:",
    "accept state: off",
    "accept state: read",
    "accept light: QEMU stub",
    "accept deep: QEMU stub",
    "accept MARK",
    "accept adc: stub",
    "accept heartbeat:",
]:
    check(marker)

open(LOG_PATH, "wb").write(log)
print("serial log:", LOG_PATH, len(log), "bytes")
proc.terminate()
try: proc.wait(timeout=5)
except subprocess.TimeoutExpired: proc.kill()
missing = [m for m, ok in checks if not ok]
print("MISSING:", missing if missing else "none")
sys.exit(1 if missing else 0)
