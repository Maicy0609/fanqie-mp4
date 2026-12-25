#!/usr/bin/env python3
"""fanqie-mp4 PIN set/change/clear QEMU verify (feat/pin-flow-verify).

boot1 fresh flash: home -> ebook shelf -> settings -> set PIN 1234 x2
boot2 same flash: lock -> 1234 unlock -> settings -> PIN manage ->
  change (verify 1234 -> 5678 x2)
boot3 same flash: lock -> 1234 rejected -> 5678 unlock -> settings ->
  PIN manage -> clear (verify 5678)
boot4 same flash: straight home, no lock.
Screenshots PPM->PNG in ~/workspace/your_files/qemu-client2/pin-*.png
Serial assertions printed PASS/FAIL; exit 1 on any FAIL.
Env: QEMU_FLASH (fresh merged 16MB flash, default
/tmp/fanqie-pin-flash.bin; build/merge per docs/qemu.md),
QEMU_SHOT_DIR. Each tap waits for the firmware touch log before
sending the next, so render lag cannot reorder the sequence.
"""
import os, socket, subprocess, sys, time
from PIL import Image

QEMU = os.path.expanduser("~/workspace/tools/qemu-esp/qemu/bin/qemu-system-xtensa")
FLASH = os.environ.get("QEMU_FLASH", "/tmp/fanqie-pin-flash.bin")
SHOT_DIR = os.environ.get(
    "QEMU_SHOT_DIR", os.path.expanduser("~/workspace/your_files/qemu-client2"))
os.makedirs(SHOT_DIR, exist_ok=True)
ENV = dict(os.environ, SDL_VIDEODRIVER="dummy", SDL_AUDIODRIVER="dummy",
           LD_LIBRARY_PATH=os.path.expanduser(
               "~/workspace/tools/qemu-esp/libslirp/usr/lib/x86_64-linux-gnu"))
SER, MON = "/tmp/qemu-pin-serial.sock", "/tmp/qemu-pin-mon.sock"

results = []
def check(name, ok):
    results.append((name, ok))
    print(("PASS " if ok else "FAIL ") + name, flush=True)

# PIN keypad centers: x cols 64/160/256, y rows 253/311/369/427
KEY = {1:(64,253),2:(160,253),3:(256,253),4:(64,311),5:(160,311),6:(256,311),
       7:(64,369),8:(160,369),9:(256,369),0:(160,427)}

class Session:
    def __init__(self, tag):
        self.tag = tag
        for p in (SER, MON):
            try: os.unlink(p)
            except FileNotFoundError: pass
        self.proc = subprocess.Popen([
            QEMU, "-machine", "esp32s3", "-m", "8M",
            "-global", "driver=ssi_psram,property=is_octal,value=true",
            "-drive", f"file={FLASH},if=mtd,format=raw",
            "-serial", f"unix:{SER},server,nowait",
            "-monitor", f"unix:{MON},server,nowait",
            "-display", "sdl", "-nic", "none",
        ], env=ENV, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        self.ser = self._connect(SER); self.ser.settimeout(0.5)
        self.log = b""
    def _connect(self, path, timeout=30):
        t0 = time.time()
        while time.time() - t0 < timeout:
            try:
                s = socket.socket(socket.AF_UNIX); s.connect(path); return s
            except OSError:
                time.sleep(0.2)
        raise RuntimeError(f"connect {path} timeout")
    def drain(self, secs):
        t0 = time.time()
        while time.time() - t0 < secs:
            try:
                d = self.ser.recv(65536)
                if d: self.log += d
            except socket.timeout:
                pass
    def wait_for(self, marker, timeout=90):
        t0 = time.time()
        while time.time() - t0 < timeout:
            self.drain(0.5)
            if marker.encode() in self.log:
                return True
            if self.proc.poll() is not None:
                return False
        return False
    def has(self, marker):
        return marker.encode() in self.log
    def tap(self, x, y, wait=1.0):
        # 同步等固件真正处理了这一下（touch 日志计数 +1）再发下一下，
        # 避免渲染滞后时点按排队/截图拍到上一屏。
        before = self.log.count(b"touch x=")
        self.ser.sendall(f"t {x} {y}\n".encode())
        t0 = time.time()
        while time.time() - t0 < 30:
            self.drain(0.3)
            if self.log.count(b"touch x=") > before:
                break
        else:
            raise RuntimeError(f"tap {x},{y} not processed in 30s")
        self.drain(wait)
    def type_pin(self, pin):
        for ch in pin:
            x, y = KEY[int(ch)]
            self.tap(x, y, wait=0.6)
        self.drain(1.5)
    def shot(self, name):
        self.drain(1.5)
        ppm = f"/tmp/{name}.ppm"
        mon = self._connect(MON, 10); mon.settimeout(2)
        try: mon.recv(65536)
        except socket.timeout: pass
        mon.sendall(f"screendump {ppm}\n".encode())
        time.sleep(1.5)
        try: mon.recv(65536)
        except socket.timeout: pass
        mon.close()
        png = os.path.join(SHOT_DIR, name + ".png")
        Image.open(ppm).save(png)
        print("shot", png, flush=True)
    def goto_settings(self):
        self.tap(84, 164)    # home 电子书 -> shelf
        self.tap(224, 64)    # shelf 设置 -> settings
    def close(self):
        open(f"/tmp/qemu-pin-{self.tag}.log", "wb").write(self.log)
        self.proc.terminate()
        try: self.proc.wait(timeout=5)
        except subprocess.TimeoutExpired: self.proc.kill()

# ---- boot1: set PIN 1234 ----
s = Session("boot1")
check("boot1 ready", s.wait_for("ready:"))
s.drain(2)
check("boot1 no PIN, home", s.has("pin_enabled=false") and s.has("ready: screen=Home"))
s.shot("pin-01-home-boot")
s.goto_settings()
s.shot("pin-02-settings-nopin")
s.tap(160, 64)  # PIN row -> setup EnterNew
s.shot("pin-03-setup-enter-new")
s.type_pin("1234")
s.shot("pin-04-setup-confirm")
s.type_pin("1234")
check("boot1 PIN set log", s.has("settings: lock PIN set/changed"))
s.shot("pin-05-settings-pin-set")
s.close()

# ---- boot2: unlock 1234, change to 5678 ----
s = Session("boot2")
check("boot2 ready", s.wait_for("ready:"))
s.drain(2)
check("boot2 PIN on, lock screen", s.has("pin_enabled=true") and s.has("ready: screen=Lock"))
s.shot("pin-06-lock-1234")
s.type_pin("1234")
check("boot2 old PIN unlock log", s.has("lock: PIN accepted"))
s.shot("pin-07-home-after-unlock-1234")
s.goto_settings()
s.tap(160, 64)  # PIN row -> manage
s.shot("pin-08-pin-manage")
s.tap(160, 208)  # 更改 PIN -> VerifyOld
s.shot("pin-09-change-verify-old")
s.type_pin("1234")
s.shot("pin-10-change-enter-new")
s.type_pin("5678")
s.shot("pin-11-change-confirm")
s.type_pin("5678")
check("boot2 PIN changed log", s.has("settings: lock PIN set/changed"))
s.shot("pin-12-settings-after-change")
s.close()

# ---- boot3: 1234 rejected, 5678 unlock, clear PIN ----
s = Session("boot3")
check("boot3 ready", s.wait_for("ready:"))
s.drain(2)
check("boot3 PIN on, lock screen", s.has("pin_enabled=true") and s.has("ready: screen=Lock"))
s.shot("pin-13-lock-after-change")
s.type_pin("1234")
check("boot3 old PIN rejected log", s.has("lock: wrong PIN"))
check("boot3 old PIN did not unlock", not s.has("lock: PIN accepted"))
s.shot("pin-14-lock-old-pin-rejected")
s.type_pin("5678")
check("boot3 new PIN unlock log", s.has("lock: PIN accepted"))
s.shot("pin-15-home-after-unlock-5678")
s.goto_settings()
s.tap(160, 64)  # PIN row -> manage
s.tap(160, 276)  # 关闭 PIN -> VerifyOld
s.shot("pin-16-clear-verify-old")
s.type_pin("5678")
check("boot3 PIN cleared log", s.has("settings: lock PIN cleared"))
s.shot("pin-17-settings-after-clear")
s.close()

# ---- boot4: straight home ----
s = Session("boot4")
check("boot4 ready", s.wait_for("ready:"))
s.drain(2)
check("boot4 no PIN, straight home", s.has("pin_enabled=false") and s.has("ready: screen=Home"))
s.shot("pin-18-home-no-lock-after-clear")
s.close()

fails = [n for n, ok in results if not ok]
print(f"== {len(results)-len(fails)}/{len(results)} PASS ==")
if fails:
    print("FAILED:", fails); sys.exit(1)
