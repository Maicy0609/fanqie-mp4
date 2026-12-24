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

#[cfg_attr(feature = "qemu", allow(dead_code))]
mod backlight;
// board/ui/settings 含骨架阶段先定下来的引脚表、几何常量与
// 设置存取 API，调用方（完整 UI/状态机）尚未接入，dead_code
// 警告是预期状态；逐项 allow 太吵，模块级放行并在此说明。
// 接入调用方后应去掉对应 allow，让真死代码重新被警告。
#[allow(dead_code)]
mod board;
mod bookmark;
mod display;
mod font;
mod power;
#[cfg(feature = "qemu")]
mod qemu;
#[allow(dead_code)]
mod settings;
#[cfg_attr(feature = "qemu", allow(dead_code))]
mod storage;
mod sync;
#[cfg_attr(feature = "qemu", allow(dead_code))]
mod touch;
#[allow(dead_code)]
mod ui;
mod util;
#[cfg_attr(feature = "qemu", allow(dead_code))]
mod wifi;

use std::time::{Duration, Instant};

#[cfg(not(feature = "qemu"))]
use esp_idf_svc::hal::gpio::AnyInputPin;
use esp_idf_svc::hal::gpio::PinDriver;
#[cfg(not(feature = "qemu"))]
use esp_idf_svc::hal::gpio::Pull;
use esp_idf_svc::hal::peripherals::Peripherals;

#[cfg(not(feature = "qemu"))]
use backlight::Backlight;
use backlight::DEFAULT_PERCENT;
use power::{IdleTracker, ReaderAction, WakeBranch};
use reader_core::wifi::WifiState;

/// 骨架阶段的屏状态：阅读占位页 / 设置页 / Wi-Fi 屏 /
/// 同步屏 / 服务器地址与 Token 键盘。完整导航状态机
/// （锁屏→主屏→电子书）在 reader-core nav，接入时替换
/// 这里，不要在此长出第二套导航。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Reading,
    Settings,
    Wifi,
    /// 手动同步屏（进屏不联网，点「开始同步」才联网）。
    Sync,
    /// 服务器地址键盘；`return_to` 决定关键盘后回哪屏。
    ServerKeyboard {
        return_to: KbReturn,
    },
    /// 同步 Token 键盘（掩码）；`return_to` 同上。
    TokenKeyboard {
        return_to: KbReturn,
    },
}

/// 键盘屏关闭后回哪屏（设置/Wi-Fi/同步三处都能进键盘）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KbReturn {
    Settings,
    Wifi,
    Sync,
}

impl KbReturn {
    fn screen(self) -> Screen {
        match self {
            KbReturn::Settings => Screen::Settings,
            KbReturn::Wifi => Screen::Wifi,
            KbReturn::Sync => Screen::Sync,
        }
    }
}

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
    // 锁屏→主屏→电子书状态机纯逻辑在 reader-core，接入时启动页
    // 由 wake_target + 是否深睡唤醒决定（默认回阅读页）。冷却状态
    // 必须在显示锁屏前读完，重启不能绕过。packed 里现阶段用
    // Wi-Fi 扫描时长（默认 30 秒）。
    let mut device_settings = settings::load();

    // --- TF 卡：失败降级无书模式，不阻塞开机 ---
    // QEMU 无 SDMMC 可靠模型（docs/qemu.md）：跳过挂载走无卡降级。
    #[cfg(feature = "qemu")]
    let _sdcard: Option<storage::SdCard> = {
        log::warn!("qemu: sdcard mount skipped (stub)");
        None
    };
    #[cfg(not(feature = "qemu"))]
    let _sdcard = match storage::SdCard::mount() {
        Ok(card) => Some(card),
        Err(e) => {
            log::warn!("sdcard mount failed: {e:?} (continuing without TF card)");
            None
        }
    };

    #[cfg_attr(feature = "qemu", allow(unused_variables))]
    let peripherals = Peripherals::take().expect("peripherals already taken");

    // --- Wi-Fi 服务：只建状态机+读 NVS 凭据，射频懒初始化、
    // 不自动扫描（省电口径，见 wifi 模块头）。系统事件循环
    // 在这里 take 一次，clone 给 wifi 服务订阅断开事件。
    // QEMU 无 Wi-Fi 射频模型：不构造服务，Wi-Fi 屏渲染走
    // render_screen 的 None 分支（设置页真文字版）。
    #[cfg(feature = "qemu")]
    let mut wifi_service: Option<wifi::WifiService> = {
        log::warn!("qemu: wifi service skipped (stub)");
        None
    };
    #[cfg(not(feature = "qemu"))]
    let mut wifi_service = match esp_idf_svc::eventloop::EspSystemEventLoop::take() {
        Ok(sysloop) => Some(wifi::WifiService::new(
            peripherals.modem,
            sysloop,
            device_settings.packed.wifi_scan_timeout_secs,
        )),
        Err(e) => {
            log::error!("system event loop take failed: {e:?} (wifi disabled)");
            None
        }
    };

    // --- 同步服务：读 NVS token + 当前服务器地址建配置，
    // 不联网（手动同步口径，见 sync 模块头）。地址真相源
    // 在 WifiService，变更后 refresh_config 同步过来。
    let mut sync_service =
        sync::SyncService::new(wifi_service.as_ref().and_then(|s| s.server_address()));

    // BOOT 键（GPIO0，低有效）：骨架里作下一页键。
    // 注意它同时是 strapping/下载模式脚，只在运行期读电平，
    // 不要拿它做深睡唤醒（power 模块已硬拒绝）。
    // esp-idf-hal 0.48：上拉在 PinDriver::input 构造时传入，
    // set_pull 已是私有方法，不能再单独调。
    #[cfg(not(feature = "qemu"))]
    let boot_button =
        PinDriver::input(peripherals.pins.gpio0, Pull::Up).expect("BOOT button pin init failed");
    // QEMU GPIO 只有浅模型且 GPIO0 读数恒低（实测开机即
    // 误翻一页）：冒烟构建不读 BOOT 键，翻页靠串口注入。
    #[cfg(feature = "qemu")]
    let boot_button: Option<PinDriver<'_, esp_idf_svc::hal::gpio::Input>> = None;

    // --- 显示 + 首帧 + 背光（顺序：先刷帧再开背光，防闪白）---
    let mut display = match display::Display::new() {
        Ok(mut d) => {
            d.render_reading_placeholder(current.offset);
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

    #[cfg(feature = "qemu")]
    let mut backlight = match qemu::QemuBacklight::new() {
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
    #[cfg(not(feature = "qemu"))]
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
    #[cfg(feature = "qemu")]
    let mut touch = Some(qemu::QemuTouch::new());
    #[cfg(not(feature = "qemu"))]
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
    let mut screen = Screen::Reading;
    let mut last_tick = Instant::now();
    let mut last_redraw = Instant::now();

    loop {
        let now_secs = start.elapsed().as_secs();
        let mut page_turn: Option<i32> = None;

        // Wi-Fi 状态机 tick：扫描超时判定 + 射频事件轮询。
        // delta 用真实流逝时间（触摸等待抬起会阻塞主循环，
        // 扫描上限不能因此被拉长）。
        let delta_ms = last_tick.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        last_tick = Instant::now();
        if let Some(service) = wifi_service.as_mut() {
            service.tick(delta_ms);
        }
        // 非阅读屏周期重绘（扫描已用秒数/连接状态
        // 变化靠它刷新；完整 UI 后改为状态变化才重绘）。
        if screen != Screen::Reading && last_redraw.elapsed() >= Duration::from_millis(500) {
            render_screen(
                &mut display,
                screen,
                wifi_service.as_ref(),
                &device_settings,
                current.offset,
                &sync_service,
            );
            last_redraw = Instant::now();
        }

        // 触摸：INT 边沿到达或轮询兜底（分支 B 靠轮询）。
        // 阅读屏热区左右各占屏宽 1/3，中间进设置页；
        // 设置/Wi-Fi/同步/键盘屏按 ui 模块命中分发。
        if let Some(t) = touch.as_mut() {
            let edge = t.int_edge_pending();
            match t.poll() {
                Ok(Some(point)) => {
                    log::info!(
                        "touch x={} y={} strength={} (int_edges={}) screen={screen:?}",
                        point.x,
                        point.y,
                        point.strength,
                        t.int_edge_count()
                    );
                    idle.note_activity(now_secs);
                    match screen {
                        Screen::Reading => {
                            page_turn = match ui::classify_reading_tap(point.x) {
                                ui::TapZone::PrevPage => Some(-1),
                                ui::TapZone::NextPage => Some(1),
                                ui::TapZone::Menu => {
                                    // TODO: 菜单页（目录/数字跳章/亮度）；
                                    // 骨架阶段中间热区进设置页，
                                    // Wi-Fi 入口在设置里。
                                    screen = Screen::Settings;
                                    render_screen(
                                        &mut display,
                                        screen,
                                        wifi_service.as_ref(),
                                        &device_settings,
                                        current.offset,
                                        &sync_service,
                                    );
                                    last_redraw = Instant::now();
                                    None
                                }
                            };
                        }
                        Screen::Settings => {
                            screen = handle_settings_tap(
                                point.x,
                                point.y,
                                &mut device_settings,
                                wifi_service.as_mut(),
                                &mut sync_service,
                            );
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                current.offset,
                                &sync_service,
                            );
                            last_redraw = Instant::now();
                        }
                        Screen::Wifi => {
                            screen = handle_wifi_tap(point.x, point.y, wifi_service.as_mut());
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                current.offset,
                                &sync_service,
                            );
                            last_redraw = Instant::now();
                        }
                        Screen::Sync => {
                            screen = handle_sync_tap(
                                point.x,
                                point.y,
                                wifi_service.as_mut(),
                                &mut sync_service,
                            );
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                current.offset,
                                &sync_service,
                            );
                            last_redraw = Instant::now();
                        }
                        Screen::ServerKeyboard { return_to } => {
                            if let Some(service) = wifi_service.as_mut() {
                                if let Some(keyboard) = service.server_keyboard() {
                                    if let Some(key) =
                                        ui::keyboard_tap_at(keyboard, point.x, point.y)
                                    {
                                        if service.press_server_key(key) {
                                            screen = return_to.screen();
                                            // 地址可能变了，同步配置跟上。
                                            sync_service.refresh_config(service.server_address());
                                        } else if let Some(notice) = service.server_notice() {
                                            log::info!("server keyboard: {notice}");
                                        }
                                    }
                                }
                            }
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                current.offset,
                                &sync_service,
                            );
                            last_redraw = Instant::now();
                        }
                        Screen::TokenKeyboard { return_to } => {
                            if let Some(keyboard) = sync_service.token_keyboard() {
                                if let Some(key) = ui::keyboard_tap_at(keyboard, point.x, point.y) {
                                    if sync_service.press_token_key(key) {
                                        screen = return_to.screen();
                                        sync_service.refresh_config(
                                            wifi_service.as_ref().and_then(|s| s.server_address()),
                                        );
                                    } else if let Some(notice) = sync_service.token_notice() {
                                        log::info!("token keyboard: {notice}");
                                    }
                                }
                            }
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                current.offset,
                                &sync_service,
                            );
                            last_redraw = Instant::now();
                        }
                    }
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

        // BOOT 键下降沿 = 阅读屏下一页（其它屏不响应，
        // 避免设置/Wi-Fi 屏误触翻页改书签）。
        #[cfg(not(feature = "qemu"))]
        let boot_low = boot_button.is_low();
        #[cfg(feature = "qemu")]
        let boot_low = boot_button.as_ref().map(|b| b.is_low()).unwrap_or(false);
        if boot_low && !boot_was_low && screen == Screen::Reading {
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
                d.render_reading_placeholder(current.offset);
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

/// 按当前屏渲染真文字界面并整帧刷新（字库见 font 模块：
/// TF 三档为主、内置 16px 兜底）。
fn render_screen(
    display: &mut Option<display::Display>,
    screen: Screen,
    wifi_service: Option<&wifi::WifiService>,
    device_settings: &settings::Settings,
    offset: u32,
    sync_service: &sync::SyncService,
) {
    let Some(display) = display.as_mut() else {
        return;
    };
    match screen {
        Screen::Reading => display.render_reading_placeholder(offset),
        Screen::Settings => {
            let wifi_label = wifi_service
                .and_then(|service| service.flow().connected_ssid())
                .map(|ssid| format!("已连接 {ssid}"))
                .unwrap_or_else(|| "未连接".to_string());
            display.render_settings(
                &wifi_label,
                device_settings.packed.wifi_scan_timeout_secs,
                wifi_service.and_then(|service| service.server_address()),
                sync_service.token_saved(),
                &sync_service.state().message(),
            );
        }
        Screen::Wifi => match wifi_service {
            Some(service) => display.render_wifi(service.flow()),
            None => display.render_settings(
                "Wi-Fi 不可用",
                device_settings.packed.wifi_scan_timeout_secs,
                None,
                sync_service.token_saved(),
                &sync_service.state().message(),
            ),
        },
        Screen::Sync => display.render_sync(sync_service.state()),
        Screen::ServerKeyboard { .. } => match wifi_service.and_then(|s| s.server_keyboard()) {
            Some(keyboard) => display.render_keyboard(
                "同步服务器",
                "服务器地址",
                "如 http://192.168.1.10:18921",
                keyboard,
                wifi_service.and_then(|s| s.server_notice()),
            ),
            None => display.render_reading_placeholder(offset),
        },
        Screen::TokenKeyboard { .. } => match sync_service.token_keyboard() {
            // Token 键盘与 Wi-Fi 密码共用真文字键盘屏（掩码）。
            Some(keyboard) => display.render_keyboard(
                "同步 Token",
                "Token（掩码显示）",
                "输入同步 Token",
                keyboard,
                sync_service.token_notice(),
            ),
            None => display.render_sync(sync_service.state()),
        },
    }
    if let Err(e) = display.flush_full_frame() {
        log::error!("frame flush failed: {e:?}");
    }
}

/// 设置屏点按：Wi-Fi 行进 Wi-Fi 屏（不自动扫描），
/// 扫描时长行左半减小/右半增大档位并落盘，服务器行进
/// 键盘，行外区域回阅读屏。返回下一屏。
fn handle_settings_tap(
    x: u16,
    y: u16,
    device_settings: &mut settings::Settings,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
) -> Screen {
    match ui::settings_row_at(x, y) {
        Some(ui::SettingsRow::Wifi) => {
            if let Some(service) = wifi_service {
                log::info!(
                    "settings: open wifi screen (state={:?} connected={:?}, no auto scan)",
                    service.flow().state(),
                    service.flow().connected_ssid()
                );
                Screen::Wifi
            } else {
                log::warn!("settings: wifi unavailable (event loop init failed)");
                Screen::Settings
            }
        }
        Some(ui::SettingsRow::WifiScanTimeout) => {
            let current = device_settings.packed.wifi_scan_timeout_secs;
            let next = if x < board::LCD_WIDTH / 2 {
                reader_core::prev_wifi_scan_timeout_secs(current)
            } else {
                reader_core::next_wifi_scan_timeout_secs(current)
            };
            if next != current {
                device_settings.packed.wifi_scan_timeout_secs = next;
                match settings::save_packed(&device_settings.packed) {
                    Ok(()) => log::info!("settings: wifi scan timeout {current}s -> {next}s"),
                    Err(e) => log::error!("settings: save scan timeout failed: {e:?}"),
                }
                if let Some(service) = wifi_service {
                    service.set_scan_timeout_secs(next);
                }
            }
            Screen::Settings
        }
        Some(ui::SettingsRow::SyncServer) => {
            if let Some(service) = wifi_service {
                log::info!(
                    "settings: open server keyboard (current={})",
                    service.server_address().unwrap_or("-")
                );
                service.open_server_keyboard();
                Screen::ServerKeyboard {
                    return_to: KbReturn::Settings,
                }
            } else {
                Screen::Settings
            }
        }
        Some(ui::SettingsRow::SyncToken) => {
            log::info!(
                "settings: open token keyboard (saved={})",
                sync_service.token_saved()
            );
            sync_service.open_token_keyboard();
            Screen::TokenKeyboard {
                return_to: KbReturn::Settings,
            }
        }
        Some(ui::SettingsRow::Sync) => {
            log::info!(
                "settings: open sync screen (state={}, no auto network)",
                sync_service.state().message()
            );
            Screen::Sync
        }
        None => Screen::Reading,
    }
}

/// Wi-Fi 屏点按分发（命中几何在 ui::wifi_tap_at）。
/// 返回下一屏：列表「返回」回设置，其余留在 Wi-Fi 屏；
/// 「服务器地址」进键盘屏。
fn handle_wifi_tap(x: u16, y: u16, wifi_service: Option<&mut wifi::WifiService>) -> Screen {
    let Some(service) = wifi_service else {
        return Screen::Settings;
    };
    let Some(tap) = ui::wifi_tap_at(service.flow(), x, y) else {
        return Screen::Wifi;
    };
    match tap {
        ui::WifiTap::ScanButton => match service.flow().state() {
            WifiState::Scanning => service.cancel_scan(),
            _ => service.start_scan(),
        },
        ui::WifiTap::Network(index) => service.select_network(index),
        ui::WifiTap::Back => return Screen::Settings,
        ui::WifiTap::ServerAddress => {
            service.open_server_keyboard();
            return Screen::ServerKeyboard {
                return_to: KbReturn::Wifi,
            };
        }
        ui::WifiTap::Key(key) => service.press_password_key(key),
        ui::WifiTap::StatusButton(index) => {
            // 按钮语义随状态（docs/ui.md 连接状态屏）。
            match (service.flow().state(), index) {
                (WifiState::Connecting, 0) => service.cancel_connect(),
                (WifiState::Connected, 0) => {
                    service.open_server_keyboard();
                    return Screen::ServerKeyboard {
                        return_to: KbReturn::Wifi,
                    };
                }
                (WifiState::Connected, 1) => service.disconnect(),
                (WifiState::Connected, 2) => service.back_to_list(),
                (WifiState::Failed, 0) => service.retry_connect(),
                (WifiState::Failed, 1) => service.edit_password(),
                (WifiState::Failed, 2) => service.back_to_list(),
                _ => {}
            }
        }
    }
    Screen::Wifi
}

/// 同步屏点按分发（命中几何在 ui::sync_tap_at）。
/// 「开始同步」是唯一联网入口：Wi-Fi 未连接时 SyncService
/// 只提示、不自动联网。返回下一屏。
fn handle_sync_tap(
    x: u16,
    y: u16,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
) -> Screen {
    let Some(tap) = ui::sync_tap_at(x, y) else {
        return Screen::Sync;
    };
    match tap {
        ui::SyncTap::Start => {
            let connected = wifi_service
                .as_ref()
                .is_some_and(|s| s.flow().connected_ssid().is_some());
            // 阻塞执行完整同步（串行请求+pacing），期间
            // 同步屏停在当前帧；完成后由调用方重绘结果横幅。
            sync_service.start_sync(connected);
            if let Some(notice) = sync_service.notice() {
                log::info!("sync: {notice}");
            }
            Screen::Sync
        }
        ui::SyncTap::ServerAddress => match wifi_service {
            Some(service) => {
                service.open_server_keyboard();
                Screen::ServerKeyboard {
                    return_to: KbReturn::Sync,
                }
            }
            None => Screen::Sync,
        },
        ui::SyncTap::Token => {
            sync_service.open_token_keyboard();
            Screen::TokenKeyboard {
                return_to: KbReturn::Sync,
            }
        }
        ui::SyncTap::Back => Screen::Settings,
    }
}
