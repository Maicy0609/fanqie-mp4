#!/usr/bin/env python3
"""USB 串口传书发送端：把 .txt 小说经 COM 口发给阅读器。

用法：
    python usb-upload.py COM3 小说.txt
    python usb-upload.py COM3 小说.txt --name 书名.txt

先在阅读器进 设置→手动同步→USB 传书，点「开始接收」，
再运行本脚本。协议 FQUP（reader-core upload 模块）：
8KB 分块停等 ACK，CRC32 校验，Nak 重传。
依赖 pyserial：pip install pyserial
"""

import argparse
import binascii
import struct
import sys
import time

MAGIC = b"FQUP"
BEGIN, DATA, END, ABORT = 1, 2, 3, 4
ACK, NAK, DONE, ERROR, READY = 0x81, 0x82, 0x83, 0x84, 0x85
CHUNK = 8192


def frame(kind: int, seq: int, payload: bytes) -> bytes:
    body = struct.pack("<BIH", kind, seq, len(payload)) + payload
    return MAGIC + body + struct.pack("<I", binascii.crc32(body) & 0xFFFFFFFF)


def read_frame(ser, timeout: float):
    """读一帧回执，跳过日志等杂字节。返回 (kind, seq, payload) 或 None。"""
    deadline = time.time() + timeout
    buf = b""
    while time.time() < deadline:
        chunk = ser.read(256)
        if chunk:
            buf += chunk
        pos = buf.find(MAGIC)
        if pos < 0:
            buf = buf[-3:]
            continue
        buf = buf[pos:]
        if len(buf) < 11:
            continue
        kind, seq, length = struct.unpack("<BIH", buf[4:11])
        if len(buf) < 11 + length + 4:
            continue
        payload = buf[11:11 + length]
        crc_read = struct.unpack("<I", buf[11 + length:15 + length])[0]
        if binascii.crc32(buf[4:11 + length]) & 0xFFFFFFFF != crc_read:
            buf = buf[4:]
            continue
        return kind, seq, payload
    return None


def wait_ack(ser, want_seq: int, timeout: float = 10.0):
    """等 Ack(want_seq)；Nak 返回期望 seq；Error 抛错。"""
    deadline = time.time() + timeout
    while time.time() < deadline:
        got = read_frame(ser, deadline - time.time())
        if got is None:
            break
        kind, seq, payload = got
        if kind == ACK and seq == want_seq:
            return None
        if kind == NAK:
            return seq
        if kind == ERROR:
            raise SystemExit(f"设备报错：{payload.decode('utf-8', 'replace')}")
        if kind == DONE:
            return ("done", struct.unpack("<I", payload[:4])[0])
    raise SystemExit("等设备确认超时，检查阅读器是否在传书屏、线是否插好")


def main() -> int:
    parser = argparse.ArgumentParser(description="USB 串口传书到 fanqie-mp4 阅读器")
    parser.add_argument("port", help="串口，如 COM3")
    parser.add_argument("file", help="要传的 .txt 文件")
    parser.add_argument("--name", help="设备上显示的文件名（默认用原文件名）")
    args = parser.parse_args()

    try:
        import serial
    except ImportError:
        raise SystemExit("缺 pyserial：pip install pyserial")

    data = open(args.file, "rb").read()
    name = args.name or args.file.replace("\\", "/").rsplit("/", 1)[-1]
    if not name.lower().endswith(".txt"):
        raise SystemExit("只传 .txt 文件")
    name_bytes = name.encode("utf-8")
    total_crc = binascii.crc32(data) & 0xFFFFFFFF
    print(f"《{name}》{len(data)} 字节，{(len(data) + CHUNK - 1) // CHUNK} 块")

    # DTR/RTS 拉低防 ESP32-S3 进下载模式。
    ser = serial.Serial()
    ser.port = args.port
    ser.baudrate = 115200
    ser.timeout = 0.2
    ser.dtr = False
    ser.rts = False
    ser.open()
    try:
        # 等设备 Ready（也容忍没等到：Begin 本身能同步）。
        read_frame(ser, 2.0)
        begin = struct.pack("<QIB", len(data), total_crc, len(name_bytes)) + name_bytes
        ser.write(frame(BEGIN, 0, begin))
        wait_ack(ser, 0)
        seq = 0
        offset = 0
        retries = 0
        while offset < len(data):
            chunk = data[offset:offset + CHUNK]
            ser.write(frame(DATA, seq, chunk))
            nak = wait_ack(ser, seq)
            if nak is not None:
                # 设备期望 nak 块：回退重传。
                retries += 1
                if retries > 20:
                    raise SystemExit("重传次数过多，中止")
                seq = nak
                offset = seq * CHUNK
                continue
            seq += 1
            offset += len(chunk)
            print(f"\r{offset * 100 // len(data)}% ({offset}/{len(data)})", end="")
        print()
        ser.write(frame(END, 0, b""))
        result = wait_ack(ser, -1, timeout=120.0)
        if isinstance(result, tuple) and result[0] == "done":
            print(f"完成：设备已导入，共 {result[1]} 章，去书架看")
            return 0
        raise SystemExit("设备未回 Done")
    finally:
        ser.close()


if __name__ == "__main__":
    sys.exit(main())
