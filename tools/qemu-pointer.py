#!/usr/bin/env python3
"""QEMU 指针辅助：透明覆盖窗画十字指针，方向键移动，空格模拟点击。

用法（Windows，QEMU 串口走 TCP 时）：
    python tools/qemu-pointer.py [--host 127.0.0.1] [--port 5555]
    python tools/qemu-pointer.py --selftest   # 无 GUI 自检坐标换算/按键逻辑

操作：
    方向键        移动指针（步长 8px，覆盖窗像素）
    Shift+方向键  加速（32px）
    Ctrl+方向键   微调（1px）
    空格          按当前坐标发送点击 "t x y"（换算到 320x480 并 clamp）
    n / p / m     透传固件快捷键（下一页/上一页/设置）
    鼠标拖标题条  移动覆盖窗对齐 QEMU SDL 窗口；拖右下角缩放（锁 320:480）
    [ ]           缩放覆盖窗（保持 320:480 比例）
    Esc           退出

覆盖窗默认 320x480（1:1），透明底（Windows -transparentcolor），
只有十字指针、坐标读数和边框可见。把它拖到 QEMU 窗口的画面区上对齐，
指针位置即点击位置。串口日志从 TCP 读出打印到本控制台。
"""

import argparse
import socket
import sys
import threading

SCREEN_W = 320
SCREEN_H = 480
STEP_NORMAL = 8
STEP_FAST = 32
STEP_FINE = 1
TRANSPARENT = "#010203"  # 覆盖窗透明色（Windows transparentcolor）


# ---------- 纯函数（--selftest 覆盖） ----------

def clamp(v, lo, hi):
    return max(lo, min(hi, v))


def to_screen(px, py, win_w, win_h):
    """覆盖窗内像素坐标 -> 固件屏幕坐标 320x480，clamp 到屏内。"""
    if win_w <= 0 or win_h <= 0:
        return 0, 0
    x = int(px * SCREEN_W / win_w)
    y = int(py * SCREEN_H / win_h)
    return clamp(x, 0, SCREEN_W - 1), clamp(y, 0, SCREEN_H - 1)


def move_pointer(px, py, key, shift=False, ctrl=False, win_w=SCREEN_W, win_h=SCREEN_H):
    """方向键移动指针，返回新坐标（clamp 在覆盖窗内）。非方向键原样返回。"""
    step = STEP_FINE if ctrl else STEP_FAST if shift else STEP_NORMAL
    dx, dy = {
        "Left": (-step, 0),
        "Right": (step, 0),
        "Up": (0, -step),
        "Down": (0, step),
    }.get(key, (0, 0))
    return clamp(px + dx, 0, win_w - 1), clamp(py + dy, 0, win_h - 1)


def scaled_size(win_w, delta):
    """按 320:480 比例缩放覆盖窗宽，返回 (w, h)，宽 clamp 160..960。"""
    w = clamp(win_w + delta, 160, 960)
    return w, int(w * SCREEN_H / SCREEN_W)


def key_action(keysym):
    """按键 -> 动作：('tap',) / ('send', line) / ('quit',) / None。"""
    if keysym == "space":
        return ("tap",)
    if keysym in ("n", "p", "m"):
        return ("send", keysym + "\n")
    if keysym == "Escape":
        return ("quit",)
    return None


def tap_line(px, py, win_w, win_h):
    x, y = to_screen(px, py, win_w, win_h)
    return f"t {x} {y}\n"


# ---------- 串口 TCP ----------

class SerialTcp:
    def __init__(self, host, port):
        self.sock = None
        self.host, self.port = host, port

    def connect(self):
        self.sock = socket.create_connection((self.host, self.port), timeout=5)
        self.sock.settimeout(None)
        t = threading.Thread(target=self._reader, daemon=True)
        t.start()

    def _reader(self):
        buf = b""
        try:
            while True:
                data = self.sock.recv(4096)
                if not data:
                    break
                buf += data
                while b"\n" in buf:
                    line, buf = buf.split(b"\n", 1)
                    print(line.decode("utf-8", "replace").rstrip("\r"), flush=True)
        except OSError:
            pass
        print("[pointer] 串口连接断开", flush=True)

    def send(self, line):
        if self.sock is None:
            print(f"[pointer] 未连接，丢弃 {line.strip()}", flush=True)
            return
        try:
            self.sock.sendall(line.encode())
            print(f"[pointer] -> {line.strip()}", flush=True)
        except OSError as e:
            print(f"[pointer] 发送失败 {e}", flush=True)


# ---------- GUI 覆盖窗 ----------

def run_gui(host, port):
    import tkinter as tk

    serial = SerialTcp(host, port)
    try:
        serial.connect()
        print(f"[pointer] 已连串口 tcp://{host}:{port}", flush=True)
    except OSError as e:
        print(f"[pointer] 连不上串口 {host}:{port}（{e}），先起 QEMU -Pointer", flush=True)

    root = tk.Tk()
    root.title("QEMU 指针（拖标题条对齐画面，方向键移动，空格点击）")
    root.attributes("-topmost", True)
    try:
        root.attributes("-transparentcolor", TRANSPARENT)  # Windows
    except tk.TclError:
        root.attributes("-alpha", 0.85)  # 非 Windows 退化半透明

    state = {"w": SCREEN_W, "h": SCREEN_H, "px": SCREEN_W // 2, "py": SCREEN_H // 2}
    canvas = tk.Canvas(root, width=state["w"], height=state["h"],
                       bg=TRANSPARENT, highlightthickness=0)
    canvas.pack()

    def redraw():
        w, h, px, py = state["w"], state["h"], state["px"], state["py"]
        canvas.config(width=w, height=h)
        canvas.delete("all")
        canvas.create_rectangle(0, 0, w - 1, h - 1, outline="#ff4040", width=1)
        r = 12
        canvas.create_line(px - r, py, px + r, py, fill="#ff4040", width=2)
        canvas.create_line(px, py - r, px, py + r, fill="#ff4040", width=2)
        canvas.create_oval(px - 3, py - 3, px + 3, py + 3, outline="#ff4040", width=2)
        sx, sy = to_screen(px, py, w, h)
        canvas.create_text(px + 16, py - 14, anchor="w", fill="#ff4040",
                           font=("Consolas", 11, "bold"), text=f"{sx},{sy}")

    def resize(delta):
        w, h = scaled_size(state["w"], delta)
        state["px"] = clamp(int(state["px"] * w / state["w"]), 0, w - 1)
        state["py"] = clamp(int(state["py"] * h / state["h"]), 0, h - 1)
        state["w"], state["h"] = w, h
        redraw()

    def on_key(event):
        if event.keysym in ("Left", "Right", "Up", "Down"):
            state["px"], state["py"] = move_pointer(
                state["px"], state["py"], event.keysym,
                shift=bool(event.state & 0x1), ctrl=bool(event.state & 0x4),
                win_w=state["w"], win_h=state["h"])
            redraw()
            return
        if event.keysym == "bracketleft":
            resize(-32)
            return
        if event.keysym == "bracketright":
            resize(32)
            return
        action = key_action(event.keysym)
        if action is None:
            return
        if action[0] == "tap":
            serial.send(tap_line(state["px"], state["py"], state["w"], state["h"]))
        elif action[0] == "send":
            serial.send(action[1])
        elif action[0] == "quit":
            root.destroy()

    # 鼠标：点哪指针跳哪；拖边框移动窗口（标题条由系统拖）
    def on_click(event):
        state["px"] = clamp(event.x, 0, state["w"] - 1)
        state["py"] = clamp(event.y, 0, state["h"] - 1)
        redraw()
        root.focus_set()

    root.bind("<Key>", on_key)
    canvas.bind("<Button-1>", on_click)
    redraw()
    root.focus_set()
    print("[pointer] 方向键移动（Shift 加速/Ctrl 微调），空格点击，n/p/m 透传，[ ] 缩放，Esc 退出",
          flush=True)
    root.mainloop()


# ---------- 自检 ----------

def selftest():
    cases = []

    def check(name, got, want):
        cases.append((name, got == want, got, want))

    check("to_screen 1:1 中心", to_screen(160, 240, 320, 480), (160, 240))
    check("to_screen 2x 缩放", to_screen(320, 480, 640, 960), (160, 240))
    check("to_screen clamp 右下", to_screen(9999, 9999, 320, 480), (319, 479))
    check("to_screen clamp 负", to_screen(-5, -5, 320, 480), (0, 0))
    check("to_screen 零尺寸", to_screen(10, 10, 0, 0), (0, 0))
    check("move 普通", move_pointer(100, 100, "Right"), (108, 100))
    check("move Shift 加速", move_pointer(100, 100, "Down", shift=True), (100, 132))
    check("move Ctrl 微调", move_pointer(100, 100, "Left", ctrl=True), (99, 100))
    check("move clamp 边缘", move_pointer(2, 2, "Left", shift=True), (0, 2))
    check("move 非方向键", move_pointer(5, 5, "a"), (5, 5))
    check("scaled 比例", scaled_size(320, 320), (640, 960))
    check("scaled clamp", scaled_size(320, -9999), (160, 240))
    check("tap_line", tap_line(160, 240, 320, 480), "t 160 240\n")
    check("key space", key_action("space"), ("tap",))
    check("key n 透传", key_action("n"), ("send", "n\n"))
    check("key Esc", key_action("Escape"), ("quit",))
    check("key 其它", key_action("x"), None)

    failed = 0
    for name, ok, got, want in cases:
        print(f"{'ok' if ok else 'FAIL'} {name}: got={got!r} want={want!r}")
        failed += 0 if ok else 1
    print(f"selftest: {len(cases) - failed}/{len(cases)} passed")
    return 1 if failed else 0


def main():
    ap = argparse.ArgumentParser(description="QEMU 指针辅助（方向键+空格点击）")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=5555)
    ap.add_argument("--selftest", action="store_true", help="无 GUI 自检后退出")
    args = ap.parse_args()
    if args.selftest:
        sys.exit(selftest())
    run_gui(args.host, args.port)


if __name__ == "__main__":
    main()
