//! USB 串口传书执行层：USB-Serial-JTAG 收 FQUP 帧、
//! 写 `/sdcard/books/<书名>.txt.part`、校验改名后调本地书
//! 导入。协议纯逻辑在 reader-core `upload`，本层只搬字节
//! 与落盘。传书期间暂停日志（副控制台与传书共用 COM 口，
//! 日志字节会污染帧流；接收端有魔术头重同步兜底，但
//! 发送端等 ACK 时读到日志也要跳过，暂停最干净）。

#[cfg(not(feature = "qemu"))]
use reader_core::upload::{encode_frame, frame_type, UploadEvent, UploadReceiver};
#[cfg(not(feature = "qemu"))]
use std::io::Write as _;
#[cfg(not(feature = "qemu"))]
use std::time::{Duration, Instant};

/// 传书结果（上屏文案 + Done 回执章数）。
pub struct UploadOutcome {
    pub message: String,
    pub chapters: Option<u32>,
}

/// 阻塞接收一本书。`progress(received, total, file_name)`
/// 每块回调刷屏；`cancelled()` 轮询触摸取消键。
/// 完成/失败/取消/超时都恢复日志并清理 `.part`。
#[cfg(not(feature = "qemu"))]
pub fn run_upload(
    sync_service: &mut crate::sync::SyncService,
    progress: &mut dyn FnMut(u64, u64, &str),
    cancelled: &mut dyn FnMut() -> bool,
) -> UploadOutcome {
    if !sync_service.sd_mounted() {
        return UploadOutcome {
            message: "TF 卡未挂载，先插卡再传书".to_string(),
            chapters: None,
        };
    }
    // 装 USB-Serial-JTAG 驱动。副控制台可能已装过，
    // INVALID_STATE 视为已就绪（共用同一驱动收发）。
    let mut config = esp_idf_svc::sys::usb_serial_jtag_driver_config_t {
        tx_buffer_size: 1024,
        rx_buffer_size: 16384,
    };
    let err = unsafe { esp_idf_svc::sys::usb_serial_jtag_driver_install(&mut config) };
    if err != esp_idf_svc::sys::ESP_OK && err != esp_idf_svc::sys::ESP_ERR_INVALID_STATE {
        return UploadOutcome {
            message: format!("USB 串口驱动初始化失败（{err}）"),
            chapters: None,
        };
    }

    log::info!("upload: waiting for FQUP begin, pausing logs");
    // 暂停日志：COM 口让给帧流。恢复在函数尾统一做。
    log::set_max_level(log::LevelFilter::Off);
    let outcome = receive_loop(sync_service, progress, cancelled);
    log::set_max_level(log::LevelFilter::Info);
    log::info!("upload: done: {}", outcome.message);
    outcome
}

#[cfg(feature = "qemu")]
pub fn run_upload(
    _sync_service: &mut crate::sync::SyncService,
    _progress: &mut dyn FnMut(u64, u64, &str),
    _cancelled: &mut dyn FnMut() -> bool,
) -> UploadOutcome {
    UploadOutcome {
        message: "QEMU 无 USB 串口，真机再传".to_string(),
        chapters: None,
    }
}

#[cfg(not(feature = "qemu"))]
fn send_frame(kind: u8, seq: u32, payload: &[u8]) {
    let frame = encode_frame(kind, seq, payload);
    unsafe {
        esp_idf_svc::sys::usb_serial_jtag_write_bytes(
            frame.as_ptr() as *const core::ffi::c_void,
            frame.len(),
            100,
        );
    }
}

#[cfg(not(feature = "qemu"))]
fn receive_loop(
    sync_service: &mut crate::sync::SyncService,
    progress: &mut dyn FnMut(u64, u64, &str),
    cancelled: &mut dyn FnMut() -> bool,
) -> UploadOutcome {
    let mut receiver = UploadReceiver::new();
    let mut writer: Option<std::io::BufWriter<std::fs::File>> = None;
    let mut file_name = String::new();
    let mut part_path = String::new();
    let mut last_activity = Instant::now();
    // 堆分配：主任务栈 16KB，勿放 KB 级栈数组。
    let mut buf = vec![0u8; 4096];

    send_frame(frame_type::READY, 0, &[]);
    loop {
        if cancelled() {
            cleanup_part(&part_path);
            return UploadOutcome {
                message: "已取消传书".to_string(),
                chapters: None,
            };
        }
        if last_activity.elapsed() > Duration::from_secs(60) {
            cleanup_part(&part_path);
            return UploadOutcome {
                message: "等 PC 发送超时（60 秒无数据）".to_string(),
                chapters: None,
            };
        }
        let read = unsafe {
            esp_idf_svc::sys::usb_serial_jtag_read_bytes(
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                10,
            )
        };
        if read <= 0 {
            continue;
        }
        last_activity = Instant::now();
        for event in receiver.feed(&buf[..read as usize]) {
            match event {
                UploadEvent::Begin {
                    file_name: name,
                    total,
                    ..
                } => {
                    file_name = name;
                    part_path = format!("/sdcard/books/{file_name}.part");
                    let _ = std::fs::create_dir_all("/sdcard/books");
                    match std::fs::File::create(&part_path) {
                        Ok(file) => {
                            writer = Some(std::io::BufWriter::with_capacity(8192, file));
                            progress(0, total, &file_name);
                            send_frame(frame_type::ACK, 0, &[]);
                        }
                        Err(e) => {
                            send_frame(frame_type::ERROR, 0, format!("建文件失败：{e}").as_bytes());
                            return UploadOutcome {
                                message: format!("建文件失败：{e}"),
                                chapters: None,
                            };
                        }
                    }
                }
                UploadEvent::Chunk { seq, data } => {
                    let Some(current) = writer.as_mut() else {
                        send_frame(frame_type::ERROR, seq, "文件未打开".as_bytes());
                        return UploadOutcome {
                            message: "内部错误：文件未打开".to_string(),
                            chapters: None,
                        };
                    };
                    if let Err(e) = current.write_all(&data) {
                        cleanup_part(&part_path);
                        send_frame(frame_type::ERROR, seq, format!("写卡失败：{e}").as_bytes());
                        return UploadOutcome {
                            message: format!("写卡失败：{e}"),
                            chapters: None,
                        };
                    }
                    progress(receiver.received(), receiver.total(), &file_name);
                    send_frame(frame_type::ACK, seq, &[]);
                }
                UploadEvent::Duplicate { seq } => send_frame(frame_type::ACK, seq, &[]),
                UploadEvent::Nak { expected } => send_frame(frame_type::NAK, expected, &[]),
                UploadEvent::Complete => {
                    if let Some(mut current) = writer.take() {
                        if let Err(e) = current.flush() {
                            cleanup_part(&part_path);
                            return UploadOutcome {
                                message: format!("写卡失败：{e}"),
                                chapters: None,
                            };
                        }
                    }
                    let final_path = format!("/sdcard/books/{file_name}");
                    // 同名旧书先删再改名（FAT rename 不覆盖）。
                    let _ = std::fs::remove_file(&final_path);
                    if let Err(e) = std::fs::rename(&part_path, &final_path) {
                        cleanup_part(&part_path);
                        send_frame(frame_type::ERROR, 0, format!("改名失败：{e}").as_bytes());
                        return UploadOutcome {
                            message: format!("改名失败：{e}"),
                            chapters: None,
                        };
                    }
                    // 本地书导入：切章进书架。章数按书名回查。
                    sync_service.scan_and_import_local_books();
                    let title = file_name.strip_suffix(".txt").unwrap_or(&file_name);
                    let chapters = sync_service
                        .shelf_books()
                        .iter()
                        .find(|b| b.title == title)
                        .map(|b| b.local_latest_chapter);
                    match chapters {
                        Some(n) => {
                            send_frame(frame_type::DONE, 0, &n.to_le_bytes());
                            return UploadOutcome {
                                message: format!("《{title}》已导入"),
                                chapters: Some(n),
                            };
                        }
                        None => {
                            send_frame(frame_type::ERROR, 0, "导入书架失败".as_bytes());
                            return UploadOutcome {
                                message: "文件已落卡但导入书架失败，进书架重试".to_string(),
                                chapters: None,
                            };
                        }
                    }
                }
                UploadEvent::Failed(reason) => {
                    cleanup_part(&part_path);
                    send_frame(frame_type::ERROR, 0, reason.as_bytes());
                    return UploadOutcome {
                        message: format!("传书失败：{reason}"),
                        chapters: None,
                    };
                }
                UploadEvent::Aborted => {
                    cleanup_part(&part_path);
                    return UploadOutcome {
                        message: "PC 已中止传书".to_string(),
                        chapters: None,
                    };
                }
            }
        }
    }
}

#[cfg(not(feature = "qemu"))]
fn cleanup_part(part_path: &str) {
    if !part_path.is_empty() {
        let _ = std::fs::remove_file(part_path);
    }
}
