//! USB 串口传书协议（FQUP）纯逻辑：帧编解码、CRC32、
//! 接收状态机。固件层只做字节搬运与落盘，PC 脚本
//! `tools/usb-upload.py` 按同一规格实现发送端。
//!
//! 帧格式（小端）：
//! `FQUP` 魔术 4B + type u8 + seq u32 + len u16 + payload
//! + crc32 u32（覆盖 type..payload，不含魔术与 crc 本身）。
//!   PC 到设备：Begin(1)/Data(2)/End(3)/Abort(4)；设备到 PC：
//!   Ready(0x85)/Ack(0x81)/Nak(0x82)/Done(0x83)/Error(0x84)。
//!   停等 ACK：每块 8KB，设备确认后 PC 才发下一块；
//!   Nak 带期望 seq，PC 重传该块。
//!
//! 全部自写，无外部代码借用。

use alloc::string::String;
use alloc::vec::Vec;

pub const MAGIC: &[u8; 4] = b"FQUP";
/// 单块数据上限（停等 ACK 的块大小）。
pub const CHUNK_MAX: usize = 8192;
/// 单文件上限 64MB（小说 txt 足够，防异常声明吃满卡）。
pub const FILE_MAX: u64 = 64 * 1024 * 1024;
const HEADER_LEN: usize = 4 + 1 + 4 + 2;
const CRC_LEN: usize = 4;
/// Begin payload 上限：total u64 + crc u32 + name_len u8 + 文件名。
const NAME_MAX: usize = 128;

pub mod frame_type {
    pub const BEGIN: u8 = 1;
    pub const DATA: u8 = 2;
    pub const END: u8 = 3;
    pub const ABORT: u8 = 4;
    pub const ACK: u8 = 0x81;
    pub const NAK: u8 = 0x82;
    pub const DONE: u8 = 0x83;
    pub const ERROR: u8 = 0x84;
    pub const READY: u8 = 0x85;
}

/// CRC-32/ISO-HDLC（IEEE，多项式 0xEDB88320，与 Python
/// binascii.crc32 同口径）。增量计算：传上次返回值续算。
pub fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    crc = !crc;
    for &byte in data {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

pub fn crc32(data: &[u8]) -> u32 {
    crc32_update(0, data)
}

/// 编一帧（发送端与设备回执共用）。
pub fn encode_frame(kind: u8, seq: u32, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len() + CRC_LEN);
    out.extend_from_slice(MAGIC);
    out.push(kind);
    out.extend_from_slice(&seq.to_le_bytes());
    out.extend_from_slice(&(payload.len() as u16).to_le_bytes());
    out.extend_from_slice(payload);
    let crc = crc32(&out[4..]);
    out.extend_from_slice(&crc.to_le_bytes());
    out
}

/// Begin payload：total u64 + total_crc u32 + name_len u8 + 文件名。
pub fn encode_begin(total: u64, total_crc: u32, file_name: &str) -> Vec<u8> {
    let mut payload = Vec::with_capacity(13 + file_name.len());
    payload.extend_from_slice(&total.to_le_bytes());
    payload.extend_from_slice(&total_crc.to_le_bytes());
    payload.push(file_name.len() as u8);
    payload.extend_from_slice(file_name.as_bytes());
    encode_frame(frame_type::BEGIN, 0, &payload)
}

/// 文件名校验：只收 `.txt`、无路径分隔/上级引用、非空、
/// 不以点开头（隐藏文件与 `.part` 中间态不许冒充）。
pub fn validate_file_name(name: &str) -> Result<(), &'static str> {
    if name.is_empty() || name.len() > NAME_MAX {
        return Err("文件名长度不合法");
    }
    if name.contains('/') || name.contains('\\') || name.contains("..") {
        return Err("文件名不能带路径");
    }
    if name.starts_with('.') {
        return Err("文件名不能以点开头");
    }
    if !name.to_ascii_lowercase().ends_with(".txt") || name.len() <= 4 {
        return Err("只收 .txt 文件");
    }
    Ok(())
}

/// 接收事件（固件按此落盘/回执）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadEvent {
    /// Begin 合法：开 `.part` 文件准备接收。
    Begin {
        file_name: String,
        total: u64,
        total_crc: u32,
    },
    /// 顺序数据块：写盘后回 Ack(seq)。
    Chunk { seq: u32, data: Vec<u8> },
    /// 重复块（ACK 丢失时 PC 重传）：不写盘，回 Ack(seq)。
    Duplicate { seq: u32 },
    /// CRC 错/乱序：回 Nak(expected)。
    Nak { expected: u32 },
    /// End 且总长与总 CRC 都对：改名导入，回 Done。
    Complete,
    /// End 但校验不过 / 协议错误：回 Error 并复位。
    Failed(&'static str),
    /// PC 主动中止。
    Aborted,
}

/// 接收状态机：字节流喂入（任意分片），事件流产出。
/// 魔术头之前字节（日志残留等）自动跳过重新同步。
#[derive(Debug, Default)]
pub struct UploadReceiver {
    buf: Vec<u8>,
    active: bool,
    total: u64,
    total_crc: u32,
    received: u64,
    running_crc: u32,
    expected_seq: u32,
}

impl UploadReceiver {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn received(&self) -> u64 {
        self.received
    }

    pub fn total(&self) -> u64 {
        self.total
    }

    pub fn reset(&mut self) {
        *self = Self::default();
    }

    pub fn feed(&mut self, bytes: &[u8]) -> Vec<UploadEvent> {
        self.buf.extend_from_slice(bytes);
        let mut events = Vec::new();
        loop {
            // 同步到魔术头：找不到就只保留尾部可能的半个魔术。
            match find_magic(&self.buf) {
                Some(0) => {}
                Some(pos) => {
                    self.buf.drain(..pos);
                }
                None => {
                    let keep = self.buf.len().min(3);
                    let drain = self.buf.len() - keep;
                    self.buf.drain(..drain);
                    break;
                }
            }
            if self.buf.len() < HEADER_LEN {
                break;
            }
            let kind = self.buf[4];
            let seq = u32::from_le_bytes(self.buf[5..9].try_into().unwrap());
            let len = usize::from(u16::from_le_bytes(self.buf[9..11].try_into().unwrap()));
            if len > CHUNK_MAX + 256 {
                // 长度字段不可信：丢魔术头重新同步。
                self.buf.drain(..4);
                continue;
            }
            let frame_len = HEADER_LEN + len + CRC_LEN;
            if self.buf.len() < frame_len {
                break;
            }
            let payload: Vec<u8> = self.buf[HEADER_LEN..HEADER_LEN + len].to_vec();
            let crc_read =
                u32::from_le_bytes(self.buf[HEADER_LEN + len..frame_len].try_into().unwrap());
            let crc_ok = crc32(&self.buf[4..HEADER_LEN + len]) == crc_read;
            self.buf.drain(..frame_len);
            if !crc_ok {
                if self.active {
                    events.push(UploadEvent::Nak {
                        expected: self.expected_seq,
                    });
                }
                continue;
            }
            self.handle(kind, seq, payload, &mut events);
        }
        events
    }

    fn handle(&mut self, kind: u8, seq: u32, payload: Vec<u8>, events: &mut Vec<UploadEvent>) {
        match kind {
            frame_type::BEGIN => {
                if payload.len() < 13 {
                    events.push(UploadEvent::Failed("Begin 帧不完整"));
                    return;
                }
                let total = u64::from_le_bytes(payload[0..8].try_into().unwrap());
                let total_crc = u32::from_le_bytes(payload[8..12].try_into().unwrap());
                let name_len = usize::from(payload[12]);
                if payload.len() != 13 + name_len {
                    events.push(UploadEvent::Failed("Begin 文件名长度对不上"));
                    return;
                }
                let Ok(name) = core::str::from_utf8(&payload[13..]) else {
                    events.push(UploadEvent::Failed("文件名不是 UTF-8"));
                    return;
                };
                if let Err(reason) = validate_file_name(name) {
                    events.push(UploadEvent::Failed(reason));
                    return;
                }
                if total == 0 || total > FILE_MAX {
                    events.push(UploadEvent::Failed("文件大小不合法"));
                    return;
                }
                // 新 Begin 覆盖旧会话（PC 重连重传从头来）。
                self.active = true;
                self.total = total;
                self.total_crc = total_crc;
                self.received = 0;
                self.running_crc = 0;
                self.expected_seq = 0;
                events.push(UploadEvent::Begin {
                    file_name: String::from(name),
                    total,
                    total_crc,
                });
            }
            frame_type::DATA => {
                if !self.active {
                    events.push(UploadEvent::Failed("未 Begin 就发数据"));
                    return;
                }
                if seq < self.expected_seq {
                    events.push(UploadEvent::Duplicate { seq });
                    return;
                }
                if seq > self.expected_seq {
                    events.push(UploadEvent::Nak {
                        expected: self.expected_seq,
                    });
                    return;
                }
                if payload.len() > CHUNK_MAX || self.received + payload.len() as u64 > self.total {
                    events.push(UploadEvent::Failed("数据块超出声明总长"));
                    self.reset();
                    return;
                }
                self.received += payload.len() as u64;
                self.running_crc = crc32_update(self.running_crc, &payload);
                self.expected_seq += 1;
                events.push(UploadEvent::Chunk { seq, data: payload });
            }
            frame_type::END => {
                if !self.active {
                    events.push(UploadEvent::Failed("未 Begin 就 End"));
                    return;
                }
                let ok = self.received == self.total && self.running_crc == self.total_crc;
                self.reset();
                if ok {
                    events.push(UploadEvent::Complete);
                } else {
                    events.push(UploadEvent::Failed("总长或总 CRC 校验不过"));
                }
            }
            frame_type::ABORT => {
                self.reset();
                events.push(UploadEvent::Aborted);
            }
            _ => {}
        }
    }
}

fn find_magic(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == MAGIC)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    fn begin_frame(data: &[u8], name: &str) -> Vec<u8> {
        encode_begin(data.len() as u64, crc32(data), name)
    }

    #[test]
    fn crc32_known_vector() {
        // CRC-32/ISO-HDLC 标准校验值（binascii.crc32 同口径）。
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
        let inc = crc32_update(crc32(b"1234"), b"56789");
        assert_eq!(inc, 0xCBF4_3926);
    }

    #[test]
    fn full_transfer_byte_by_byte() {
        let data: Vec<u8> = (0..20_000u32).map(|i| (i % 251) as u8).collect();
        let mut rx = UploadReceiver::new();
        let mut events = Vec::new();
        let mut stream = begin_frame(&data, "致各位玩家.txt");
        for (seq, chunk) in data.chunks(CHUNK_MAX).enumerate() {
            stream.extend(encode_frame(frame_type::DATA, seq as u32, chunk));
        }
        stream.extend(encode_frame(frame_type::END, 0, &[]));
        for byte in &stream {
            events.extend(rx.feed(&[*byte]));
        }
        assert!(matches!(events[0], UploadEvent::Begin { .. }));
        let got: Vec<u8> = events
            .iter()
            .filter_map(|e| match e {
                UploadEvent::Chunk { data, .. } => Some(data.clone()),
                _ => None,
            })
            .flatten()
            .collect();
        assert_eq!(got, data);
        assert_eq!(events.last(), Some(&UploadEvent::Complete));
    }

    #[test]
    fn garbage_before_magic_resyncs() {
        let data = b"hello book";
        let mut rx = UploadReceiver::new();
        let mut stream = b"I (123) log: noise FQ".to_vec();
        stream.extend(begin_frame(data, "a.txt"));
        stream.extend(encode_frame(frame_type::DATA, 0, data));
        stream.extend(encode_frame(frame_type::END, 0, &[]));
        let events = rx.feed(&stream);
        assert_eq!(events.last(), Some(&UploadEvent::Complete));
    }

    #[test]
    fn bad_crc_chunk_naks_then_retransmit_ok() {
        let data = b"0123456789";
        let mut rx = UploadReceiver::new();
        rx.feed(&begin_frame(data, "a.txt"));
        let mut bad = encode_frame(frame_type::DATA, 0, data);
        let last = bad.len() - 5;
        bad[last] ^= 0xFF;
        assert_eq!(rx.feed(&bad), vec![UploadEvent::Nak { expected: 0 }]);
        let events = rx.feed(&encode_frame(frame_type::DATA, 0, data));
        assert!(matches!(events[0], UploadEvent::Chunk { seq: 0, .. }));
        assert_eq!(
            rx.feed(&encode_frame(frame_type::END, 0, &[])),
            vec![UploadEvent::Complete]
        );
    }

    #[test]
    fn duplicate_and_out_of_order() {
        let data = vec![7u8; CHUNK_MAX + 10];
        let mut rx = UploadReceiver::new();
        rx.feed(&begin_frame(&data, "a.txt"));
        // 乱序先到 seq=1 → Nak(0)。
        assert_eq!(
            rx.feed(&encode_frame(frame_type::DATA, 1, &data[CHUNK_MAX..])),
            vec![UploadEvent::Nak { expected: 0 }]
        );
        rx.feed(&encode_frame(frame_type::DATA, 0, &data[..CHUNK_MAX]));
        // ACK 丢失重传 seq=0 → Duplicate 不重复写。
        assert_eq!(
            rx.feed(&encode_frame(frame_type::DATA, 0, &data[..CHUNK_MAX])),
            vec![UploadEvent::Duplicate { seq: 0 }]
        );
        rx.feed(&encode_frame(frame_type::DATA, 1, &data[CHUNK_MAX..]));
        assert_eq!(
            rx.feed(&encode_frame(frame_type::END, 0, &[])),
            vec![UploadEvent::Complete]
        );
    }

    #[test]
    fn end_with_wrong_total_crc_fails() {
        let mut rx = UploadReceiver::new();
        rx.feed(&encode_begin(4, 0xDEAD_BEEF, "a.txt"));
        rx.feed(&encode_frame(frame_type::DATA, 0, b"data"));
        assert!(matches!(
            rx.feed(&encode_frame(frame_type::END, 0, &[]))[0],
            UploadEvent::Failed(_)
        ));
        assert!(!rx.is_active());
    }

    #[test]
    fn rejects_bad_names_and_sizes() {
        for name in ["../evil.txt", "a/b.txt", ".hidden.txt", "book.epub", ".txt"] {
            assert!(validate_file_name(name).is_err(), "{name}");
        }
        assert!(validate_file_name("致各位玩家：本服空气即将私有化.txt").is_ok());
        let mut rx = UploadReceiver::new();
        assert!(matches!(
            rx.feed(&encode_begin(FILE_MAX + 1, 0, "a.txt"))[0],
            UploadEvent::Failed(_)
        ));
        assert!(matches!(
            rx.feed(&encode_begin(0, 0, "a.txt"))[0],
            UploadEvent::Failed(_)
        ));
    }

    #[test]
    fn abort_and_rebegin() {
        let data = b"xyz";
        let mut rx = UploadReceiver::new();
        rx.feed(&begin_frame(data, "a.txt"));
        assert_eq!(
            rx.feed(&encode_frame(frame_type::ABORT, 0, &[])),
            vec![UploadEvent::Aborted]
        );
        rx.feed(&begin_frame(data, "b.txt"));
        rx.feed(&encode_frame(frame_type::DATA, 0, data));
        assert_eq!(
            rx.feed(&encode_frame(frame_type::END, 0, &[])),
            vec![UploadEvent::Complete]
        );
    }

    #[test]
    fn overshoot_chunk_fails() {
        let mut rx = UploadReceiver::new();
        rx.feed(&encode_begin(4, crc32(b"data"), "a.txt"));
        assert!(matches!(
            rx.feed(&encode_frame(frame_type::DATA, 0, b"data!"))[0],
            UploadEvent::Failed(_)
        ));
    }
}
