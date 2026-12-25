//! fanqie-mp4 固件入口 — JC3248W535C_I_Y 番茄小说阅读器骨架。
//!
//! 启动流程（方案书 §5.3 分支 A 第 1 条）：
//!   初始化日志/PM → NVS 读书签 → 挂 TF → 读本地书架 →
//!   书签校验通过则恢复到书/章/页、否则进书架 →
//!   初始化 LCD/触摸/背光 → 渲染首帧 → 开背光 → 事件循环。
//!
//! 降级原则：任何外设失败都打日志后继续跑事件循环，
//! 不 panic 重启循环——没插卡、init 表未填（预期黑屏）时也要能
//! 从串口日志看到卡在哪一步。阅读页读本地章节文件
//! （`/sdcard/books/<book_id>/<chapter_index>.txt`），分页与
//! 翻页状态机在 reader-core `reading`，本层只做文件加载、
//! 触摸分发、渲染与书签落盘（刷帧后写，见 bookmark 模块）。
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
use reader_core::keyboard::{TextInput, TextInputConfig, TextKey};
use reader_core::wifi::WifiState;
use reader_core::{PageTurn, PinyinConfig, PinyinIme, ReadingSession, Resume};

/// 屏状态：阅读页（本地章节）/ 书架 / 设置页 / Wi-Fi 屏 /
/// 同步屏 / 服务器地址键盘（token 硬编码，无输入屏）。
/// 完整导航状态机
/// （锁屏→主屏→电子书）在 reader-core nav，接入时替换
/// 这里，不要在此长出第二套导航。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Screen {
    Reading,
    /// 本地书架（阅读中间热区进；搜索/同步更新/设置入口）。
    Shelf,
    /// 搜索屏：拼音输入法 + 英文键盘。
    Search,
    /// 搜索结果（点行加入本地书架）。
    SearchResults,
    /// 一键更新进度/汇总屏。
    Update,
    Settings,
    Wifi,
    /// 手动同步屏（进屏不联网，点「开始同步」才联网）。
    Sync,
    /// 服务器地址键盘；`return_to` 决定关键盘后回哪屏。
    ServerKeyboard {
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
    let saved_bookmark = bookmark::load();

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
    let sd_mounted = _sdcard.is_some();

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

    // --- 同步服务：按当前服务器地址建配置（token 硬编码
    // 常量，见 sync 模块头），不联网。地址真相源
    // 在 WifiService，变更后 refresh_config 同步过来。
    let mut sync_service = sync::SyncService::new(
        wifi_service.as_ref().and_then(|s| s.server_address()),
        sd_mounted,
    );

    // --- 阅读恢复：书签对当前书架校验（下标+校验值+本地
    // 章数）通过且章节文件读得到，才直达阅读页；任何一步
    // 不成立都进书架，不打开错书、不白屏。
    let mut reading: Option<ReadingSession> = saved_bookmark
        .and_then(|bm| restore_reading(bm, &sync_service, device_settings.packed.font_px()));
    let mut screen = if reading.is_some() {
        Screen::Reading
    } else {
        Screen::Shelf
    };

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
            d.set_dark_mode(device_settings.packed.dark_mode);
            match (screen, reading.as_ref()) {
                (Screen::Reading, Some(session)) => d.render_reading(session),
                (Screen::Reading, None) => d.render_reading_empty(),
                _ => d.render_shelf(sync_service.shelf_books(), 0, sync_service.shelf_notice()),
            }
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
        "ready: screen={screen:?} reading={} backlight={}%",
        reading
            .as_ref()
            .map(|r| format!(
                "book={} chapter={} page={}/{}",
                r.book_id(),
                r.chapter_index() + 1,
                r.page_index() + 1,
                r.page_count()
            ))
            .unwrap_or_else(|| String::from("none")),
        backlight.as_ref().map(|b| b.percent()).unwrap_or(0)
    );

    // --- 事件循环 ---
    let start = Instant::now();
    let mut idle = IdleTracker::new(0);
    let mut boot_was_low = false;
    let mut ui_state = UiState::default();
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
                reading.as_ref(),
                &sync_service,
                &ui_state,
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
                                    // 中间热区进本地书架（搜索/
                                    // 同步更新/设置入口都在书架）。
                                    screen = Screen::Shelf;
                                    render_screen(
                                        &mut display,
                                        screen,
                                        wifi_service.as_ref(),
                                        &device_settings,
                                        reading.as_ref(),
                                        &sync_service,
                                        &ui_state,
                                    );
                                    last_redraw = Instant::now();
                                    None
                                }
                            };
                        }
                        Screen::Shelf => {
                            screen = handle_shelf_tap(
                                point.x,
                                point.y,
                                &mut display,
                                wifi_service.as_mut(),
                                &mut sync_service,
                                &mut ui_state,
                                &mut reading,
                                device_settings.packed.font_px(),
                            );
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
                            );
                            // 刷帧后落书签（bookmark 模块顺序口径）：
                            // 点书打开/返回正在读的书都刷新位置。
                            if screen == Screen::Reading {
                                save_reading_bookmark(reading.as_ref());
                            }
                            last_redraw = Instant::now();
                        }
                        Screen::Search => {
                            screen = handle_search_tap(
                                point.x,
                                point.y,
                                &mut display,
                                wifi_service.as_mut(),
                                &mut sync_service,
                                &mut ui_state,
                            );
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
                            );
                            last_redraw = Instant::now();
                        }
                        Screen::SearchResults => {
                            screen = handle_results_tap(
                                point.x,
                                point.y,
                                &mut sync_service,
                                &mut ui_state,
                            );
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
                            );
                            last_redraw = Instant::now();
                        }
                        Screen::Update => {
                            screen = handle_update_tap(
                                point.x,
                                point.y,
                                &mut display,
                                wifi_service.as_mut(),
                                &mut sync_service,
                                &mut ui_state,
                            );
                            render_screen(
                                &mut display,
                                screen,
                                wifi_service.as_ref(),
                                &device_settings,
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
                            );
                            last_redraw = Instant::now();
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
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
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
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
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
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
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
                                reading.as_ref(),
                                &sync_service,
                                &ui_state,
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
            let moved = turn_page(dir, &mut reading, &sync_service);
            // 顺序（方案书 §5.3/§5.4）：先整帧刷新，后写书签 commit。
            render_screen(
                &mut display,
                screen,
                wifi_service.as_ref(),
                &device_settings,
                reading.as_ref(),
                &sync_service,
                &ui_state,
            );
            last_redraw = Instant::now();
            if moved {
                save_reading_bookmark(reading.as_ref());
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
                    save_reading_bookmark(reading.as_ref());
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
    reading: Option<&ReadingSession>,
    sync_service: &sync::SyncService,
    ui_state: &UiState,
) {
    let Some(display) = display.as_mut() else {
        return;
    };
    // 主题真相源在 settings：每次渲染前同步，设置页切换
    // 后紧接着的 render_screen 即以新主题重绘。
    display.set_dark_mode(device_settings.packed.dark_mode);
    match screen {
        Screen::Reading => match reading {
            Some(session) => display.render_reading(session),
            None => display.render_reading_empty(),
        },
        Screen::Shelf => display.render_shelf(
            sync_service.shelf_books(),
            ui_state.shelf_page,
            ui_state
                .shelf_notice
                .as_deref()
                .or_else(|| sync_service.shelf_notice()),
        ),
        Screen::Search => display.render_search_keyboard(
            &ui_state.search_input,
            &ui_state.ime,
            ui_state.search_notice.as_deref(),
        ),
        Screen::SearchResults => display.render_search_results(
            sync_service.search_query(),
            sync_service.search_hits(),
            ui_state.results_page,
            ui_state.results_notice.as_deref(),
            sync_service.shelf_books(),
        ),
        Screen::Update => display.render_update(
            sync_service.update_headline(),
            sync_service.update_detail(),
            sync_service.update_failed(),
        ),
        Screen::Settings => {
            let wifi_label = wifi_service
                .and_then(|service| service.flow().connected_ssid())
                .map(|ssid| format!("已连接 {ssid}"))
                .unwrap_or_else(|| "未连接".to_string());
            display.render_settings(
                &wifi_label,
                device_settings.packed.wifi_scan_timeout_secs,
                wifi_service.and_then(|service| service.server_address()),
                &sync_service.state().message(),
                device_settings.packed.dark_mode,
            );
        }
        Screen::Wifi => match wifi_service {
            Some(service) => display.render_wifi(service.flow()),
            None => display.render_settings(
                "Wi-Fi 不可用",
                device_settings.packed.wifi_scan_timeout_secs,
                None,
                &sync_service.state().message(),
                device_settings.packed.dark_mode,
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
            None => display.render_reading_empty(),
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
        Some(ui::SettingsRow::Sync) => {
            log::info!(
                "settings: open sync screen (state={}, no auto network)",
                sync_service.state().message()
            );
            Screen::Sync
        }
        Some(ui::SettingsRow::DarkMode) => {
            device_settings.packed.dark_mode = !device_settings.packed.dark_mode;
            match settings::save_packed(&device_settings.packed) {
                Ok(()) => log::info!(
                    "settings: dark mode {}",
                    if device_settings.packed.dark_mode {
                        "on"
                    } else {
                        "off"
                    }
                ),
                Err(e) => log::error!("settings: save dark mode failed: {e:?}"),
            }
            Screen::Settings
        }
        None => Screen::Shelf,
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
        ui::SyncTap::Back => Screen::Settings,
    }
}

/// 书架/搜索/更新屏的 UI 状态（分页、提示、拼音输入）。
struct UiState {
    shelf_page: usize,
    shelf_notice: Option<String>,
    results_page: usize,
    results_notice: Option<String>,
    /// 已上屏关键词（明文，64 字上限与 sync-client 一致）。
    search_input: TextInput,
    /// 拼音输入法：字母进缓冲，候选点选上屏。
    ime: PinyinIme,
    search_notice: Option<String>,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            shelf_page: 0,
            shelf_notice: None,
            results_page: 0,
            results_notice: None,
            search_input: TextInput::new(TextInputConfig::plain(
                sync_client::MAX_SEARCH_QUERY_CHARS,
            )),
            ime: PinyinIme::with_config(PinyinConfig {
                page_size: ui::SEARCH_CANDIDATE_PAGE_SIZE,
                ..PinyinConfig::default()
            }),
            search_notice: None,
        }
    }
}

fn page_count(total: usize) -> usize {
    total.div_ceil(ui::LIBRARY_PAGE_ROWS).max(1)
}

fn visible_on_page(total: usize, page: usize) -> usize {
    total
        .saturating_sub(page * ui::LIBRARY_PAGE_ROWS)
        .min(ui::LIBRARY_PAGE_ROWS)
}

/// 书架屏点按：搜索/同步更新/设置/返回 + 点书打开本地
/// 章节阅读 + 列表翻页。
/// 同步更新是阻塞联网入口：自动连已存 Wi-Fi →
/// UpdateFlow 逐本检测逐章下载（进度回调刷屏）→
/// 断开 Wi-Fi 省电（仅本次自动连的）。
// 参数即 main 持有的服务集合（显示/Wi-Fi/同步/UI 状态/
// 阅读会话/字号），打包成结构体只为过 lint 不划算。
#[allow(clippy::too_many_arguments)]
fn handle_shelf_tap(
    x: u16,
    y: u16,
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    font_px: u16,
) -> Screen {
    let total = sync_service.shelf_books().len();
    let visible = visible_on_page(total, ui_state.shelf_page);
    match ui::shelf_tap_at(x, y, visible) {
        Some(ui::ShelfTap::Search) => {
            ui_state.search_notice = None;
            Screen::Search
        }
        Some(ui::ShelfTap::SyncUpdate) => {
            run_update_blocking(display, wifi_service, sync_service, ui_state)
        }
        Some(ui::ShelfTap::Settings) => Screen::Settings,
        Some(ui::ShelfTap::Back) => {
            if let Some(session) = reading.as_mut() {
                // 同步更新可能刚下载了新章节，章数以书架为准。
                if let Some(book) = sync_service
                    .shelf_books()
                    .iter()
                    .find(|b| b.book_id == session.book_id())
                {
                    session.set_local_chapters(book.local_latest_chapter);
                }
                Screen::Reading
            } else {
                ui_state.shelf_notice = Some(String::from("尚未打开书籍，点一本书开始阅读"));
                Screen::Shelf
            }
        }
        Some(ui::ShelfTap::Row(row)) => {
            let index = ui_state.shelf_page * ui::LIBRARY_PAGE_ROWS + row;
            open_book(index, sync_service, ui_state, reading, font_px)
        }
        Some(ui::ShelfTap::PrevPage) => {
            ui_state.shelf_page = ui_state.shelf_page.saturating_sub(1);
            Screen::Shelf
        }
        Some(ui::ShelfTap::NextPage) => {
            ui_state.shelf_page = (ui_state.shelf_page + 1).min(page_count(total) - 1);
            Screen::Shelf
        }
        None => Screen::Shelf,
    }
}

/// 书架点书：打开本地章节进阅读页。无本地章节/章节文件
/// 缺失时留在书架并把原因写进提示行（明确上屏，不静默）。
/// 点正在读的同一本书直接回阅读页、保留当前章/页；
/// 打开另一本从第一章开始（单书签设计，只记最近一本）。
fn open_book(
    index: usize,
    sync_service: &sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    font_px: u16,
) -> Screen {
    let Some(book) = sync_service.shelf_books().get(index).cloned() else {
        return Screen::Shelf;
    };
    if reading
        .as_ref()
        .is_some_and(|r| r.book_id() == book.book_id)
    {
        // 书架可能刚同步更新过本地章数，刷新后再回阅读页。
        if let Some(session) = reading.as_mut() {
            session.set_local_chapters(book.local_latest_chapter);
        }
        ui_state.shelf_notice = None;
        return Screen::Reading;
    }
    if book.local_latest_chapter == 0 {
        ui_state.shelf_notice = Some(format!("《{}》本地无章节，先同步更新", book.title));
        log::info!(
            "reading: open refused, book={} has no local chapters",
            book.book_id
        );
        return Screen::Shelf;
    }
    match sync_service.load_local_chapter(&book.book_id, 0) {
        Ok(text) => {
            log::info!(
                "reading: open book={} title={} local_chapters={}",
                book.book_id,
                book.title,
                book.local_latest_chapter
            );
            *reading = Some(ReadingSession::open(
                index,
                book.book_id,
                book.title,
                book.local_latest_chapter,
                0,
                &text,
                reader_core::reading_layout(font_px),
                Resume::Start,
            ));
            ui_state.shelf_notice = None;
            Screen::Reading
        }
        Err(message) => {
            log::warn!("reading: open book={} failed: {message}", book.book_id);
            ui_state.shelf_notice = Some(message);
            Screen::Shelf
        }
    }
}

/// 开机恢复阅读位置：书签须与当前书架对得上（下标在界内、
/// 校验值匹配、章节在本地章数内）且章节文件读得到，
/// 任一不成立返回 None 进书架，绝不打开错书。
fn restore_reading(
    bookmark: reader_core::ShelfBookmark,
    sync_service: &sync::SyncService,
    font_px: u16,
) -> Option<ReadingSession> {
    let book = sync_service.shelf_books().get(bookmark.shelf_index)?;
    if !bookmark.matches(bookmark.shelf_index, &book.book_id) {
        log::warn!(
            "reading: bookmark shelf_index={} does not match book={} (shelf reordered?), ignoring",
            bookmark.shelf_index,
            book.book_id
        );
        return None;
    }
    if bookmark.chapter_index >= book.local_latest_chapter {
        log::warn!(
            "reading: bookmark chapter={} beyond local {} chapters, ignoring",
            bookmark.chapter_index + 1,
            book.local_latest_chapter
        );
        return None;
    }
    match sync_service.load_local_chapter(&book.book_id, bookmark.chapter_index) {
        Ok(text) => {
            log::info!(
                "reading: restored book={} chapter={} char_offset={}",
                book.book_id,
                bookmark.chapter_index + 1,
                bookmark.char_offset
            );
            Some(ReadingSession::open(
                bookmark.shelf_index,
                book.book_id.clone(),
                book.title.clone(),
                book.local_latest_chapter,
                bookmark.chapter_index,
                &text,
                reader_core::reading_layout(font_px),
                Resume::CharOffset(bookmark.char_offset),
            ))
        }
        Err(message) => {
            log::warn!("reading: restore failed: {message}");
            None
        }
    }
}

/// 翻一页（dir>0 下一页、dir<0 上一页），跨章时加载相邻
/// 章节：章末下一页进下一章第一页，章首上一页回上一章
/// 末页。返回位置是否真的移动（决定是否落书签）；到书
/// 首/书末或章节文件缺失只设屏上 notice、不移动。
fn turn_page(
    dir: i32,
    reading: &mut Option<ReadingSession>,
    sync_service: &sync::SyncService,
) -> bool {
    let Some(session) = reading.as_mut() else {
        return false;
    };
    // 同步更新可能刚下载了新章节，本地章数以书架为准。
    if let Some(book) = sync_service
        .shelf_books()
        .iter()
        .find(|b| b.book_id == session.book_id())
    {
        session.set_local_chapters(book.local_latest_chapter);
    }
    let outcome = if dir > 0 {
        session.next_page()
    } else {
        session.prev_page()
    };
    let moved = match outcome {
        PageTurn::Turned => true,
        PageTurn::NeedChapter {
            chapter_index,
            resume,
        } => match sync_service.load_local_chapter(session.book_id(), chapter_index) {
            Ok(text) => {
                session.load_chapter(chapter_index, &text, resume);
                true
            }
            Err(message) => {
                log::warn!(
                    "reading: load chapter {} failed: {message}",
                    chapter_index + 1
                );
                session.note_load_failed(message);
                false
            }
        },
        PageTurn::AtStart | PageTurn::AtEnd => false,
    };
    log::info!(
        "reading: turn dir={dir} moved={moved} book={} chapter={}/{} page={}/{}",
        session.book_id(),
        session.chapter_index() + 1,
        session.local_chapters(),
        session.page_index() + 1,
        session.page_count()
    );
    moved
}

/// 当前阅读位置落 NVS 书签（单 u64 原子写）。调用时机：
/// 整帧刷新之后（bookmark 模块头顺序口径）。无打开的书
/// 或书架下标超打包范围时只打日志，不写坏值。
fn save_reading_bookmark(reading: Option<&ReadingSession>) {
    let Some(session) = reading else {
        return;
    };
    match session.bookmark() {
        Some(bookmark) => {
            if let Err(e) = bookmark::save(bookmark) {
                log::error!("bookmark save failed: {e:?}");
            }
        }
        None => log::warn!(
            "bookmark not saved: shelf_index={} exceeds packed format",
            session.shelf_index()
        ),
    }
}

/// 搜索屏点按：拼音候选/翻页/英文上屏/键盘键。
/// 字母进拼音缓冲；退格先删拼音缓冲、空了删已上屏字；
/// 空格有候选时选第一个、无缓冲时插入空格；
/// 确认（搜索键）拼上未上屏拼音片段一起搜。
fn handle_search_tap(
    x: u16,
    y: u16,
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
) -> Screen {
    let Some(tap) = ui::search_tap_at(
        &ui_state.search_input,
        ui_state.ime.candidates().len(),
        x,
        y,
    ) else {
        return Screen::Search;
    };
    match tap {
        ui::SearchTap::EnglishCommit => {
            commit_ime_as_english(ui_state);
            Screen::Search
        }
        ui::SearchTap::Candidate(index) => {
            if let Some(ch) = ui_state.ime.select(index) {
                ui_state.search_input.press(TextKey::Char(ch));
                ui_state.search_notice = None;
            }
            Screen::Search
        }
        ui::SearchTap::PrevCandidates => {
            ui_state.ime.prev_page();
            Screen::Search
        }
        ui::SearchTap::NextCandidates => {
            ui_state.ime.next_page();
            Screen::Search
        }
        ui::SearchTap::Key(key) => match key {
            TextKey::Char(c) if c.is_ascii_alphabetic() => {
                ui_state.ime.push_letter(c);
                ui_state.search_notice = None;
                Screen::Search
            }
            TextKey::Backspace => {
                if !ui_state.ime.backspace() {
                    ui_state.search_input.press(TextKey::Backspace);
                }
                Screen::Search
            }
            TextKey::Space => {
                if !ui_state.ime.candidates().is_empty() {
                    if let Some(ch) = ui_state.ime.select(0) {
                        ui_state.search_input.press(TextKey::Char(ch));
                    }
                } else if ui_state.ime.is_empty() {
                    ui_state.search_input.press(TextKey::Space);
                }
                Screen::Search
            }
            TextKey::Confirm => {
                let mut keyword = String::from(ui_state.search_input.text());
                keyword.push_str(ui_state.ime.input());
                let keyword = keyword.trim().to_string();
                if keyword.is_empty() {
                    ui_state.search_notice = Some(String::from("请输入书名、作者或拼音"));
                    return Screen::Search;
                }
                run_search_blocking(display, wifi_service, sync_service, ui_state, &keyword)
            }
            TextKey::Cancel => {
                ui_state.ime.clear();
                Screen::Shelf
            }
            other => {
                // 数字/符号：先把拼音缓冲英文上屏保顺序。
                if matches!(other, TextKey::Char(_) | TextKey::Text(_)) {
                    commit_ime_as_english(ui_state);
                }
                ui_state.search_input.press(other);
                Screen::Search
            }
        },
    }
}

/// 拼音缓冲原样上屏到关键词（英文/拼音片段）。
fn commit_ime_as_english(ui_state: &mut UiState) {
    let buffer = String::from(ui_state.ime.input());
    for c in buffer.chars() {
        ui_state.search_input.press(TextKey::Char(c));
    }
    ui_state.ime.clear();
    ui_state.search_notice = None;
}

/// 搜索结果屏点按：点行一键加入本地书架并落盘。
fn handle_results_tap(
    x: u16,
    y: u16,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
) -> Screen {
    let total = sync_service.search_hits().len();
    let visible = visible_on_page(total, ui_state.results_page);
    match ui::results_tap_at(x, y, visible) {
        Some(ui::ResultsTap::Back) => Screen::Shelf,
        Some(ui::ResultsTap::Row(row)) => {
            let index = ui_state.results_page * ui::LIBRARY_PAGE_ROWS + row;
            ui_state.results_notice = Some(sync_service.add_search_hit(index));
            Screen::SearchResults
        }
        Some(ui::ResultsTap::PrevPage) => {
            ui_state.results_page = ui_state.results_page.saturating_sub(1);
            Screen::SearchResults
        }
        Some(ui::ResultsTap::NextPage) => {
            ui_state.results_page = (ui_state.results_page + 1).min(page_count(total) - 1);
            Screen::SearchResults
        }
        None => Screen::SearchResults,
    }
}

/// 更新屏点按：重试更新（失败续跑）/返回书架。
fn handle_update_tap(
    x: u16,
    y: u16,
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
) -> Screen {
    match ui::update_tap_at(x, y) {
        Some(ui::UpdateTap::Retry) => {
            run_update_blocking(display, wifi_service, sync_service, ui_state)
        }
        Some(ui::UpdateTap::Back) => Screen::Shelf,
        None => Screen::Update,
    }
}

/// 联网前置：确保 Wi-Fi 已连接。未连时用已保存凭证
/// 自动连（进度刷屏）；返回本次是否自动连的（事后
/// 断开省电只断自己连的，用户手动连的不断）。
/// QEMU 无射频走 mock，直接放行。
#[cfg_attr(feature = "qemu", allow(clippy::needless_return))]
fn ensure_wifi(
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &sync::SyncService,
) -> Result<bool, String> {
    #[cfg(feature = "qemu")]
    {
        let _ = (display, wifi_service, sync_service);
        return Ok(false);
    }
    #[cfg(not(feature = "qemu"))]
    {
        if !sync_service.has_config() {
            return Err(String::from("请先在设置里填同步服务器地址"));
        }
        let Some(service) = wifi_service else {
            return Err(String::from("Wi-Fi 不可用"));
        };
        if service.is_connected() {
            return Ok(false);
        }
        let mut progress = |detail: &str| {
            if let Some(d) = display.as_mut() {
                d.render_progress("连接 Wi-Fi", detail);
                let _ = d.flush_full_frame();
            }
        };
        service.connect_saved_blocking(&mut progress)?;
        Ok(true)
    }
}

fn disconnect_if_auto(wifi_service: Option<&mut wifi::WifiService>, auto_connected: bool) {
    if auto_connected {
        if let Some(service) = wifi_service {
            service.disconnect_and_radio_off();
            log::info!("wifi: disconnected after sync/search (power saving)");
        }
    }
}

/// 阻塞搜索：自动连 Wi-Fi → 发 search 请求 → 结果屏；
/// 失败停在搜索屏显示原因。事后断开自动连的 Wi-Fi。
fn run_search_blocking(
    display: &mut Option<display::Display>,
    mut wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    keyword: &str,
) -> Screen {
    let auto_connected = match ensure_wifi(display, wifi_service.as_deref_mut(), sync_service) {
        Ok(auto) => auto,
        Err(message) => {
            ui_state.search_notice = Some(message);
            return Screen::Search;
        }
    };
    if let Some(d) = display.as_mut() {
        d.render_progress("搜索中…", &format!("正在搜索「{keyword}」"));
        let _ = d.flush_full_frame();
    }
    let result = sync_service.search(keyword);
    disconnect_if_auto(wifi_service, auto_connected);
    match result {
        Ok(_) => {
            ui_state.results_page = 0;
            ui_state.results_notice = None;
            ui_state.ime.clear();
            Screen::SearchResults
        }
        Err(message) => {
            ui_state.search_notice = Some(message);
            Screen::Search
        }
    }
}

/// 阻塞一键更新：自动连 Wi-Fi → UpdateFlow 动作驱动
/// （进度事件回调刷更新屏）→ 断开自动连的 Wi-Fi →
/// 停在更新屏看汇总/失败（可重试续跑）。
fn run_update_blocking(
    display: &mut Option<display::Display>,
    mut wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
) -> Screen {
    if sync_service.shelf_books().is_empty() {
        ui_state.shelf_notice = Some(String::from("书架是空的，先搜索加入书籍"));
        return Screen::Shelf;
    }
    let auto_connected = match ensure_wifi(display, wifi_service.as_deref_mut(), sync_service) {
        Ok(auto) => auto,
        Err(message) => {
            sync_service.set_update_message("更新失败", &message, true);
            return Screen::Update;
        }
    };
    {
        let mut progress = |headline: &str, detail: &str| {
            if let Some(d) = display.as_mut() {
                d.render_update(headline, detail, false);
                let _ = d.flush_full_frame();
            }
        };
        sync_service.run_update(&mut progress);
    }
    disconnect_if_auto(wifi_service, auto_connected);
    Screen::Update
}
