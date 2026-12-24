//! fanqie-mp4 固件入口 — JC3248W535C_I_Y 番茄小说阅读器骨架。
//!
//! 启动流程（方案书 §5.3 分支 A 第 1 条的骨架版）：
//!   初始化日志/PM → NVS 读书签 → 挂 TF → 初始化 LCD/触摸/背光
//!   → 渲染占位页 → 开背光 → 事件循环（触摸翻页占位 + 空闲状态机）。
//!
//! 骨架阶段的降级原则：任何外设失败都打日志后继续跑事件循环，
//! 不 panic 重启循环——没插卡、init 表未填（预期黑屏）时也要能
//! 从串口日志看到卡在哪一步。真正的阅读逻辑（排版/字库/书库）
//! 不在骨架范围内，翻页只动书签偏移占位值。
//!
//! 睡眠默认关闭（SLEEP_ENABLED=false）：INT 能否唤醒待实测决定
//! 分支 A/B（方案书 §7 验收第 3 项），实测前打开睡眠只会让
//! 调试时板子「睡死」分不清是真睡还是崩了。

mod backlight;
mod board;
mod bookmark;
mod display;
mod power;
mod settings;
mod storage;
mod touch;
mod ui;
mod util;

use std::time::{Duration, Instant};

use esp_idf_svc::hal::gpio::{AnyInputPin, PinDriver, Pull};
use esp_idf_svc::hal::peripherals::Peripherals;

use backlight::{Backlight, DEFAULT_PERCENT};
use power::{IdleTracker, ReaderAction, WakeBranch};

/// 睡眠开关：INT 实测（方案书 §7 第 3 项）决定分支后再打开，
/// 并把 WAKE_BRANCH 改成实测结论。
const SLEEP_ENABLED: bool = false;
const WAKE_BRANCH: WakeBranch = WakeBranch::BTimerPoll {
    external_button_gpio: None,
};
/// 占位翻页步长（字节）。真实分页由排版引擎算，骨架只验证
/// 「翻页 → 刷帧 → 书签落盘」链路。
const PLACEHOLDER_PAGE_BYTES: u32 = 1024;

fn main() {
    // ESP-IDF 补丁链接 + 日志。顺序不能换：link_patches 必须最先。
    esp_idf_svc::sys::link_patches();
    esp_idf_svc::log::EspLogger::initialize_default();

    log::info!(
        "fanqie-mp4 firmware {} starting (JC3248W535C_I_Y, {}x{})",
        env!("CARGO_PKG_VERSION"),
        board::LCD_WIDTH,
        board::LCD_HEIGHT
    );
    if !SLEEP_ENABLED {
        log::warn!("sleep disabled in skeleton build (INT wakeup not yet verified)");
    }

    if let Err(e) = power::configure_pm() {
        log::warn!("PM configure failed: {e:?} (continuing at fixed CPU freq)");
    }

    // --- 书签：先读，失败回退书首（bookmark::load 内部兜底）---
    if let Err(e) = bookmark::init_nvs() {
        log::error!("NVS init failed: {e:?} (bookmark load/save will fail)");
    }
    let mut current = bookmark::load();

    // --- 设置：PIN hash / 唤醒目标 / 锁屏冷却状态（settings 模块）---
    // 骨架阶段只读出打日志；锁屏→主屏→电子书状态机纯逻辑在
    // reader-core，接入时启动页由 wake_target + 是否深睡唤醒决定
    // （默认回阅读页）。冷却状态必须在显示锁屏前读完，重启不能绕过。
    let _settings = settings::load();

    // --- TF 卡：失败降级无书模式，不阻塞开机 ---
    let _sdcard = match storage::SdCard::mount() {
        Ok(card) => Some(card),
        Err(e) => {
            log::warn!("sdcard mount failed: {e:?} (continuing without TF card)");
            None
        }
    };

    let peripherals = Peripherals::take().expect("peripherals already taken");

    // BOOT 键（GPIO0，低有效）：骨架里作下一页键。
    // 注意它同时是 strapping/下载模式脚，只在运行期读电平，
    // 不要拿它做深睡唤醒（power 模块已硬拒绝）。
    let mut boot_button =
        PinDriver::input(peripherals.pins.gpio0).expect("BOOT button pin init failed");
    boot_button
        .set_pull(Pull::Up)
        .expect("BOOT button pull-up failed");

    // --- 显示 + 首帧 + 背光（顺序：先刷帧再开背光，防闪白）---
    let mut display = match display::Display::new() {
        Ok(mut d) => {
            d.render_placeholder();
            if let Err(e) = d.flush_full_frame() {
                log::error!("first frame flush failed: {e:?}");
            }
            Some(d)
        }
        Err(e) => {
            log::error!("display init failed: {e:?} (continuing headless)");
            None
        }
    };

    let mut backlight = match Backlight::new() {
        Ok(mut bl) => {
            if let Err(e) = bl.set_percent(DEFAULT_PERCENT) {
                log::error!("backlight set failed: {e:?}");
            }
            Some(bl)
        }
        Err(e) => {
            log::error!("backlight init failed: {e:?}");
            None
        }
    };

    // --- 触摸：INT 引脚所有权交给 touch 模块 ---
    let mut touch = match touch::Touch::new(AnyInputPin::from(peripherals.pins.gpio3)) {
        Ok(t) => Some(t),
        Err(e) => {
            log::error!("touch init failed: {e:?} (BOOT button only)");
            None
        }
    };

    log::info!(
        "ready: book_id={} offset={} backlight={}%",
        current.book_id,
        current.offset,
        backlight.as_ref().map(|b| b.percent()).unwrap_or(0)
    );

    // --- 事件循环占位 ---
    let start = Instant::now();
    let mut idle = IdleTracker::new(0);
    let mut boot_was_low = false;

    loop {
        let now_secs = start.elapsed().as_secs();
        let mut page_turn: Option<i32> = None;

        // 触摸：INT 边沿到达或轮询兜底（分支 B 靠轮询）。
        // 阅读热区左右各占屏宽 1/3，中间呼出菜单（ui::classify_reading_tap）。
        if let Some(t) = touch.as_mut() {
            let edge = t.int_edge_pending();
            match t.poll() {
                Ok(Some(point)) => {
                    log::info!(
                        "touch x={} y={} strength={} (int_edges={})",
                        point.x,
                        point.y,
                        point.strength,
                        t.int_edge_count()
                    );
                    page_turn = match ui::classify_reading_tap(point.x) {
                        ui::TapZone::PrevPage => Some(-1),
                        ui::TapZone::NextPage => Some(1),
                        ui::TapZone::Menu => {
                            // TODO: 菜单页（目录/数字跳章/亮度），
                            // 骨架阶段只打日志。目录页数字输入法
                            // 纯逻辑在 reader-core，键盘几何见 ui 模块。
                            log::info!("menu zone tapped (menu page not implemented yet)");
                            idle.note_activity(now_secs);
                            None
                        }
                    };
                    // 等手指抬起再处理下一次，避免一次按压连翻多页。
                    // TODO: 正式版做手势识别（点按/滑动）替代这里的阻塞等待。
                    while matches!(t.poll(), Ok(Some(_))) {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                }
                Ok(None) => {
                    if edge {
                        log::debug!("INT edge but no touch point (pulse tail?)");
                    }
                }
                Err(e) => log::warn!("touch poll failed: {e:?}"),
            }
        }

        // BOOT 键下降沿 = 下一页。
        let boot_low = boot_button.is_low();
        if boot_low && !boot_was_low {
            page_turn = Some(1);
        }
        boot_was_low = boot_low;

        if let Some(dir) = page_turn {
            idle.note_activity(now_secs);
            current.offset = if dir > 0 {
                current.offset.saturating_add(PLACEHOLDER_PAGE_BYTES)
            } else {
                current.offset.saturating_sub(PLACEHOLDER_PAGE_BYTES)
            };
            log::info!("page turn dir={dir} -> offset={}", current.offset);

            // 顺序（方案书 §5.3/§5.4）：先整帧刷新，后写书签 commit。
            if let Some(d) = display.as_mut() {
                d.render_placeholder();
                if let Err(e) = d.flush_full_frame() {
                    log::error!("frame flush failed: {e:?}");
                }
            }
            if let Err(e) = bookmark::save(current) {
                log::error!("bookmark save failed: {e:?}");
            }
        }

        // 空闲状态机：骨架阶段只判定+日志，SLEEP_ENABLED 打开后真睡。
        match idle.tick(now_secs) {
            ReaderAction::StayAwake => {}
            ReaderAction::EnterLightSleep => {
                if SLEEP_ENABLED {
                    match power::enter_light_sleep(WAKE_BRANCH) {
                        Ok(cause) => {
                            log::info!("light sleep wake: {cause:?}");
                            idle.note_activity(start.elapsed().as_secs());
                        }
                        Err(e) => log::error!("light sleep failed: {e:?}"),
                    }
                }
            }
            ReaderAction::EnterDeepSleep => {
                if SLEEP_ENABLED {
                    // 入睡前：存书签 + 关背光（不发 Sleep In，
                    // 禁止 Deep Standby，见 power 模块头）。
                    if let Err(e) = bookmark::save(current) {
                        log::error!("bookmark save before deep sleep failed: {e:?}");
                    }
                    if let Some(bl) = backlight.as_mut() {
                        let _ = bl.off();
                    }
                    match power::enter_deep_sleep(WAKE_BRANCH) {
                        Ok(never) => match never {},
                        Err(e) => {
                            log::error!("deep sleep refused/failed: {e:?}");
                            idle.note_activity(now_secs);
                        }
                    }
                }
            }
        }

        std::thread::sleep(Duration::from_millis(20));
    }
}
