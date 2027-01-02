//! fanqie-mp4 固件入口 — JC3248W535C_I_Y 番茄小说阅读器骨架。
//!
//! 启动流程：
//!   初始化日志/PM → NVS 读书签/设置（PIN 凭证 + 冷却状态）
//!   → 顶层导航定首屏（冷启动：已设 PIN 进锁屏、默认无 PIN
//!   进主屏；深睡唤醒按设置回阅读页/锁屏，无书签回主屏）
//!   → 挂 TF → 读本地书架 → 书签校验通过则预恢复阅读会话
//!   （不抢首屏：冷启动仍落主屏/锁屏，深睡唤醒回阅读页时
//!   直接接着读；恢复失败而首屏是阅读页时退回主屏）→
//!   初始化 LCD/触摸/背光 → 渲染首屏 → 开背光 → 事件循环。
//!   锁屏→主屏→电子书（书架）路径由 reader-core Nav/PinGate
//!   状态机驱动，本文件只做触摸分发、绘制调用与 NVS 落盘。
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

// 验收构建（feature=acceptance）不编译阅读器主流程，阅读器
// 模块/导入大面积 dead_code 是预期状态；只在该 feature 下
// 放行，正常/qemu 构建警告口径不变。acceptance 模块自身
// 仍受 clippy 其它 lint 约束。
#![cfg_attr(feature = "acceptance", allow(dead_code, unused_imports))]

#[cfg(feature = "acceptance")]
mod acceptance;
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
#[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
mod rgb_led;
#[allow(dead_code)]
mod settings;
#[cfg_attr(feature = "qemu", allow(dead_code))]
mod storage;
mod sync;
#[cfg_attr(feature = "qemu", allow(dead_code))]
mod touch;
#[allow(dead_code)]
mod ui;
mod upload;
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
use reader_core::num_input::InvalidReason;
use reader_core::wifi::WifiState;
use reader_core::{
    Nav, NavConfig, NavEvent, NumInput, NumInputOutcome, PageTurn, PinCredential, PinGate,
    PinOutcome, PinSetup, PinSetupOutcome, PinSetupStage, PinyinConfig, PinyinIme, ReadingSession,
    Resume,
};

/// 屏幕状态机统一在 reader-core::app（单一 Screen 枚举 +
/// AppEvent + AppState），固件不再有第二套枚举。
use reader_core::app::{ConfirmAction, DirectoryOrigin, KbReturn, Screen};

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

    // 硬件验收模式（docs/acceptance.md）：feature 开时开机
    // 直接进验收菜单/心跳，永不返回、不进阅读器；关时本行
    // 不编译，阅读器路径与原来逐行一致。
    #[cfg(feature = "acceptance")]
    acceptance::run();
    #[cfg(not(feature = "acceptance"))]
    reader_main();
}

#[cfg(not(feature = "acceptance"))]
fn reader_main() {
    log::info!(
        "fanqie-mp4 firmware {} starting (JC3248W535C_I_Y, {}x{})",
        env!("CARGO_PKG_VERSION"),
        board::LCD_WIDTH,
        board::LCD_HEIGHT
    );
    // RGB LED 默认关断（Maicy 真机反馈太亮）：尽早发全零帧。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    match rgb_led::turn_off() {
        Ok(()) => log::info!("rgb led: GPIO{} off (zero frame sent)", board::RGB_LED),
        Err(e) => log::warn!("rgb led: turn off failed: {e:?}"),
    }
    if !SLEEP_ENABLED {
        log::warn!("sleep disabled in skeleton build (INT wakeup not yet verified)");
    }
    // 单调时钟原点：PIN 冷却计时用开机后毫秒数（累计通电
    // 时间口径，剩余冷却存 NVS、开机重新锚定，见 settings）。
    let start = Instant::now();

    if let Err(e) = power::configure_pm() {
        log::warn!("PM configure failed: {e:?} (continuing at fixed CPU freq)");
    }

    // --- 书签：先读，失败回退书首（bookmark::load 内部兜底）---
    if let Err(e) = bookmark::init_nvs() {
        log::error!("NVS init failed: {e:?} (bookmark load/save will fail)");
    }
    let saved_bookmark = bookmark::load();

    // --- 设置：PIN 凭证 / 唤醒目标 / 锁屏冷却状态 ---
    // 冷却状态必须在显示锁屏前读完，重启不能绕过。
    let mut device_settings = settings::load();

    // --- 顶层导航定首屏（reader-core Nav/PinGate）---
    // PIN 真相源是 pin_hash 能否解包为凭证（默认无 PIN：
    // 解包失败即未设置，开机跳过锁屏直达主屏）；打包里的
    // pin_enabled/wake_target 是镜像，启动时按真相源同步。
    let pin_credential = device_settings.pin_hash.and_then(PinCredential::unpack);
    let pin_enabled = pin_credential.is_some();
    device_settings.packed.pin_enabled = pin_enabled;
    device_settings.packed.wake_target = device_settings.wake_target.to_core();
    let mut nav = Nav::boot(
        pin_enabled,
        NavConfig {
            home_back_locks: device_settings.packed.home_back_locks,
        },
    );
    // 深睡唤醒（整机重启路径）按设置定落点：默认回阅读页
    // （有书签才回阅读、无书回主屏），选了回锁屏则先输 PIN。
    // 冷启动不走这里，按上面的 PIN 有无进锁屏/主屏。
    if power::woke_from_deep_sleep() {
        let book_open = saved_bookmark.is_some();
        let dest = nav.wake_from_deep_sleep(device_settings.wake_target.to_core(), book_open);
        log::info!(
            "deep sleep wake: target={:?} book_open={book_open} -> {dest:?}",
            device_settings.wake_target
        );
    }
    let mut screen = Screen::from_nav(nav.screen());
    let pin_gate = match pin_credential {
        Some(credential) => PinGate::restore(
            credential,
            device_settings.pin_lock,
            start.elapsed().as_millis() as u64,
        ),
        None => PinGate::disabled(),
    };
    let mut ui_state = UiState {
        pin_gate,
        ..UiState::default()
    };
    log::info!(
        "nav boot: pin_enabled={pin_enabled} screen={screen:?} pin_fails={}",
        ui_state.pin_gate.failures()
    );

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

    // --- 字库：TF 挂载后立即加载（20/24 档齐不齐决定阅读
    // 字号是否降级回退 16px，恢复阅读会话分页前就要知道；
    // Display 建好后接管所有权）。无卡/无文件降级内置
    // 16px 兜底，不阻塞开机。
    let fonts = font::Fonts::load();
    {
        let tier = device_settings.packed.font_size;
        let has_tf = fonts.has_tf_tier(tier.px());
        log::info!(
            "font size tier={}px tf_tiers={} degraded={}",
            tier.px(),
            fonts.tf_tier_count(),
            tier.is_degraded(has_tf)
        );
    }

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
    // 章数）通过且章节文件读得到，才预恢复阅读会话；任何
    // 一步不成立都无会话，不打开错书、不白屏。首屏仍由
    // 上面的 Nav 定（冷启动无 PIN 进主屏、已设 PIN 进锁屏），
    // 预恢复只让深睡唤醒回阅读页、书架「阅读」键与点同一本
    // 书能直接接着读，不抢首屏。
    let (restore_layout, _) = reader_core::reading_layout_for_tier(
        device_settings.packed.font_size,
        fonts.has_tf_tier(device_settings.packed.font_px()),
    );
    let mut reading: Option<ReadingSession> =
        saved_bookmark.and_then(|bm| restore_reading(bm, &sync_service, restore_layout));
    if screen == Screen::Reading && reading.is_none() {
        // 深睡唤醒选了回阅读页、书签也在，但校验/读文件没
        // 过：没有可读的会话就退回主屏（Nav 同步 Back 两级：
        // Reading→Shelf→Home），不落在空阅读页。
        log::warn!("deep sleep wake to reading but bookmark restore failed, going home");
        nav.handle(NavEvent::Back);
        screen = Screen::from_nav(nav.handle(NavEvent::Back).screen);
    }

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
    let mut display = match display::Display::new(fonts) {
        Ok(d) => Some(d),
        Err(e) => {
            log::error!("display init failed: {e:?} (continuing headless)");
            None
        }
    };
    // 首帧就是导航定下的屏（锁屏/主屏/阅读页），先刷帧再开背光。
    render_screen(
        &mut display,
        screen,
        wifi_service.as_ref(),
        &device_settings,
        reading.as_ref(),
        &sync_service,
        &ui_state,
        start.elapsed().as_millis() as u64,
    );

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
    // 新板功放使能 GPIO1 低有效、板载上拉默认关；阅读器
    // 不用喇叭，启动明确拉高关断（旧板功放常开无此脚）。
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    unsafe {
        let _ = esp_idf_svc::sys::gpio_set_direction(
            board::AMP_ENABLE,
            esp_idf_svc::sys::gpio_mode_t_GPIO_MODE_OUTPUT,
        );
        let _ = esp_idf_svc::sys::gpio_set_level(board::AMP_ENABLE, 1);
        log::info!("amp: GPIO{} high (disabled)", board::AMP_ENABLE);
    }
    #[cfg(all(not(feature = "qemu"), not(feature = "board-jc4832")))]
    let touch = match touch::Touch::new(AnyInputPin::from(peripherals.pins.gpio3)) {
        Ok(t) => Some(t),
        Err(e) => {
            log::error!("touch init failed: {e:?} (BOOT button only)");
            None
        }
    };
    #[cfg(all(not(feature = "qemu"), feature = "board-jc4832"))]
    let touch = match touch::Touch::new(AnyInputPin::from(peripherals.pins.gpio47)) {
        Ok(t) => Some(t),
        Err(e) => {
            log::error!("touch init failed: {e:?} (BOOT button only)");
            None
        }
    };

    // 独立采样线程：4ms 轮询入队，主循环渲染/flush
    // 阻塞期间样本不丢（旧主循环亲自 poll，阻塞期短
    // 点按整段消失）。QEMU 注入替身同形接口不走线程。
    #[cfg(not(feature = "qemu"))]
    let mut touch = touch.map(|t| {
        // SAFETY: peripherals 引脚与主循环同寿命、永不
        // drop，延长 Touch 生命周期给采样线程不悬垂。
        let t: touch::Touch<'static> = unsafe { std::mem::transmute(t) };
        touch::TouchSampler::spawn(t, start)
    });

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
    let mut idle = IdleTracker::new(0);
    // 防烧屏熄屏保护（reader-core screen_guard）：无操作
    // 渐暗→熄屏（背光关+SLPIN），触摸/BOOT 唤醒吞掉该次
    // 输入回原页；档位在设置页（默认 5 分钟）。
    let mut screen_guard = reader_core::ScreenGuard::new(start.elapsed().as_millis() as u64);
    let mut screen_phase = reader_core::ScreenPhase::On;
    const NORMAL_BACKLIGHT_PERMILLE: u16 = DEFAULT_PERCENT as u16 * 10;
    let mut boot_was_low = false;
    let mut last_tick = Instant::now();
    let mut last_redraw = Instant::now();
    let mut last_lockout_persist = Instant::now();
    let mut last_battery_persist = Instant::now();
    // 熄屏休眠中：关背光+断 Wi-Fi+light sleep 轮询，触摸唤醒。
    let mut screen_off = false;
    // 触摸指针层去抖（reader-core touch_filter）+ 语义手势翻译。
    let mut tap_filter = reader_core::TapFilter::new();
    let mut swallow_gesture = false;
    // 语义手势识别（reader-core touch_gesture，纯逻辑单测覆盖
    // 慢滑/快滑/快甩/长按/滑出取消）。
    let mut gesture_rec = reader_core::GestureRecognizer::new();
    // 最近一次 Down 确认时刻（延迟埋点 down->tap）。
    let mut last_down_ms: u64 = 0;
    #[cfg(feature = "qemu")]
    let mut qemu_pending_up = false;

    loop {
        let loop_start = Instant::now();
        let now_secs = start.elapsed().as_secs();
        let mut page_turn: Option<i32> = None;

        // Wi-Fi 状态机 tick：扫描超时判定 + 射频事件轮询。
        // delta 用真实流逝时间（触摸等待抬起会阻塞主循环，
        // 扫描上限不能因此被拉长）。
        let delta_ms = last_tick.elapsed().as_millis().min(u128::from(u32::MAX)) as u32;
        last_tick = Instant::now();
        // 电量估计累计：主循环运行期按 Active 记账（睡眠
        // 时长在入睡/唤醒处单独记，见下方空闲状态机）；
        // 每分钟落盘一次，突然断电最多丢一分钟。
        device_settings.battery.accumulate_ms(
            if screen_off {
                // 手动熄屏休眠走 light sleep 轮询。
                reader_core::PowerState::LightSleep
            } else if screen_guard.is_off() {
                reader_core::PowerState::ScreenOff
            } else {
                reader_core::PowerState::Active
            },
            u64::from(delta_ms),
        );
        if device_settings.battery.is_calibrated()
            && last_battery_persist.elapsed() >= Duration::from_secs(60)
        {
            if let Err(e) = settings::save_battery(&device_settings.battery) {
                log::error!("battery estimate persist failed: {e:?}");
            }
            last_battery_persist = Instant::now();
        }
        if let Some(service) = wifi_service.as_mut() {
            service.tick(delta_ms);
        }
        // 锁屏冷却期间每秒把剩余冷却落盘：突然断电最多丢
        // 1 秒，重启后倒计时接着走、不能靠拔线绕过。
        if screen == Screen::Lock
            && ui_state
                .pin_gate
                .is_locked(start.elapsed().as_millis() as u64)
            && last_lockout_persist.elapsed() >= Duration::from_secs(1)
        {
            persist_lockout(
                &ui_state,
                &mut device_settings,
                start.elapsed().as_millis() as u64,
            );
            last_lockout_persist = Instant::now();
        }
        // 非阅读屏周期检查（500ms 节拍不变）：render_screen
        // 内签名门控，内容没变跳过整屏重绘（静态屏零流量
        // 省电），扫描秒数/连接状态/冷却倒计时/电量变化的
        // 那一拍签名必然变、照常重绘，可见时序不变。
        if !screen_off
            && !screen_guard.is_off()
            && screen != Screen::Reading
            && last_redraw.elapsed() >= Duration::from_millis(500)
        {
            render_screen(
                &mut display,
                screen,
                wifi_service.as_ref(),
                &device_settings,
                reading.as_ref(),
                &sync_service,
                &ui_state,
                start.elapsed().as_millis() as u64,
            );
            last_redraw = Instant::now();
        }

        // 熄屏休眠：light sleep 定时轮询（200ms），触摸
        // INT 边沿/点按在下方唤醒。INT 直唤醒未实测，
        // 定时轮询保证唤醒成立。
        #[cfg(not(feature = "qemu"))]
        if screen_off {
            let _ = power::enter_light_sleep(WakeBranch::BTimerPoll {
                external_button_gpio: None,
            });
        }

        // 触摸：INT 边沿到达或轮询兜底（分支 B 靠轮询）。
        // 阅读屏热区左右各占屏宽 1/3，中间进设置页；
        // 设置/Wi-Fi/同步/键盘屏按 ui 模块命中分发。
        if let Some(t) = touch.as_mut() {
            let edge = t.int_edge_pending();
            {
                {
                    let now_ms = start.elapsed().as_millis() as u64;
                    // 采样时刻（非消费时刻）喂去抖：渲染阻塞
                    // 后批量消费不压缩时间轴。
                    let (sample_ms, sample) = t.next_sample(now_ms);
                    // 指针层去抖事件 -> 语义手势翻译：
                    // Down 高亮（阅读屏 Down 即 Tap 保翻页速度），
                    // Move 滑出取消/滑动，长按 tick 判定，
                    // Up 未取消才 Tap（按钮抬起确认）。
                    #[cfg(feature = "qemu")]
                    let event = if qemu_pending_up {
                        qemu_pending_up = false;
                        let _ = tap_filter.feed(now_ms + 40, None);
                        let _ = tap_filter.feed(now_ms + 40, None);
                        let up = tap_filter.feed(now_ms + 40, None);
                        tap_filter.reset();
                        up
                    } else {
                        match sample {
                            Some(p) => {
                                let _ = tap_filter.feed(now_ms, Some((p.x, p.y)));
                                let d = tap_filter.feed(now_ms, Some((p.x, p.y)));
                                if d.is_some() {
                                    qemu_pending_up = true;
                                }
                                d
                            }
                            None => tap_filter.feed(now_ms, None),
                        }
                    };
                    #[cfg(not(feature = "qemu"))]
                    let event = tap_filter.feed(sample_ms, sample.map(|p| (p.x, p.y)));
                    // 统一口径：Down 只反馈，Tap 在 Up 确认
                    // （阅读屏旧 Down 即翻页会吞滑动，已改）；
                    // Swipe 达阈值即触发；长按 tick 判定。
                    let gesture = match event {
                        Some(ev) => {
                            if let reader_core::TouchEvent::Down { at_ms, .. } = ev {
                                last_down_ms = at_ms;
                            }
                            gesture_rec.feed(ev)
                        }
                        None => gesture_rec.tick(sample_ms),
                    };
                    match gesture {
                        Some(reader_core::Gesture::Down(point)) => {
                            idle.note_activity(now_secs);
                            // 熄屏/渐暗期按下只亮屏吞掉整手势，
                            // 防唤醒一摸就翻页/误触（审计口径：
                            // 渐暗期点按也只亮屏）。
                            let dimming =
                                matches!(screen_phase, reader_core::ScreenPhase::Dimming { .. });
                            let woke = screen_guard.note_activity(now_ms);
                            swallow_gesture = woke || dimming || screen_off;
                            if screen_off {
                                screen_off = false;
                                screen = Screen::Home;
                                log::info!("screen off: touch wake to home");
                            } else if swallow_gesture {
                                log::info!("screen guard: wake/dim tap swallowed");
                            }
                            if !swallow_gesture {
                                ui_state.pressed = Some((point.x, point.y));
                                // 按下反馈快路径：只推 36x36 圆环
                                // 窗口，不整屏渲染（旧路径整屏软件
                                // 渲染+diff 是点按延迟大头）。
                                let feedback_start = Instant::now();
                                if let Some(d) = display.as_mut() {
                                    d.show_pressed(point.x, point.y);
                                }
                                log::info!(
                                    "touch down x={} y={} feedback in {}ms",
                                    point.x,
                                    point.y,
                                    feedback_start.elapsed().as_millis()
                                );
                            }
                        }
                        Some(reader_core::Gesture::Tap(point)) => {
                            let tap_start = Instant::now();
                            let tap_screen = screen;
                            ui_state.pressed = None;
                            if let Some(d) = display.as_mut() {
                                d.clear_pressed();
                            }
                            let mut tap_render_ms = 0u64;
                            let mut tap_flush_ms = 0u64;
                            idle.note_activity(now_secs);
                            screen_guard.note_activity(now_ms);
                            if !swallow_gesture {
                                // 统一返回键优先（顶栏左上固定位）。
                                if ui::back_button_rect().contains(point.x, point.y) {
                                    if let Some(back) = screen.back_target() {
                                        screen = back;
                                        (tap_render_ms, tap_flush_ms) = render_screen(
                                            &mut display,
                                            screen,
                                            wifi_service.as_ref(),
                                            &device_settings,
                                            reading.as_ref(),
                                            &sync_service,
                                            &ui_state,
                                            now_ms,
                                        );
                                        last_redraw = Instant::now();
                                        log::info!(
                                            "touch back x={} y={} screen={tap_screen:?}",
                                            point.x,
                                            point.y
                                        );
                                        // 已处理，跳过下方分发。
                                        // (用标志位短路 match)
                                        // SAFETY: 纯逻辑标志。
                                        // 见下方 if !handled_back。
                                        // 这里借 swallow_gesture 复用。
                                        swallow_gesture = true;
                                    }
                                }
                            }
                            if !swallow_gesture {
                                let mut save_bookmark_after_render = false;
                                match screen {
                                    Screen::Lock => {
                                        screen = handle_lock_tap(
                                            point.x,
                                            point.y,
                                            &mut display,
                                            &mut nav,
                                            &mut ui_state,
                                            &mut device_settings,
                                            start.elapsed().as_millis() as u64,
                                        );
                                    }
                                    Screen::Home => {
                                        screen = handle_home_tap(
                                            point.x,
                                            point.y,
                                            &mut nav,
                                            &mut sync_service,
                                        );
                                    }
                                    Screen::Placeholder(_) => {
                                        if ui::placeholder_back_rect().contains(point.x, point.y) {
                                            screen =
                                                Screen::from_nav(nav.handle(NavEvent::Back).screen);
                                        }
                                    }
                                    Screen::Power => {
                                        match ui::power_button_at(point.x, point.y) {
                                            Some(0) => {
                                                // 熄屏休眠：存书签、断 Wi-Fi、
                                                // 关背光+SLPIN，触摸唤醒回主屏。
                                                save_reading_bookmark(reading.as_ref());
                                                if let Some(service) = wifi_service.as_mut() {
                                                    service.disconnect_and_radio_off();
                                                }
                                                if let Some(bl) = backlight.as_mut() {
                                                    let _ = bl.off();
                                                }
                                                if let Some(d) = display.as_mut() {
                                                    let _ = d.set_sleep(true);
                                                }
                                                screen_off = true;
                                                screen = Screen::Home;
                                                log::info!("screen off: sleep (touch to wake)");
                                            }
                                            Some(1) => {
                                                // 关机二次确认，防误触深睡。
                                                screen = Screen::Confirm {
                                                    action: ConfirmAction::PowerOff,
                                                };
                                            }
                                            Some(_) => screen = Screen::Home,
                                            None => {}
                                        }
                                    }
                                    Screen::Reading => {
                                        // 顶栏/页脚 y 区点按忽略（docs/ui.md：
                                        // 顶栏/底栏不参与翻页），不翻页不进目录。
                                        page_turn = match ui::classify_reading_tap(point.x, point.y)
                                        {
                                            None => None,
                                            Some(ui::TapZone::PrevPage) => Some(-1),
                                            Some(ui::TapZone::NextPage) => Some(1),
                                            Some(ui::TapZone::Menu) => {
                                                // 中区唤出阅读菜单 overlay，
                                                // 不再直达目录。
                                                if reading.is_some() {
                                                    screen = Screen::ReadingMenu;
                                                } else {
                                                    nav.handle(NavEvent::Back);
                                                    screen = Screen::Shelf;
                                                }
                                                None
                                            }
                                        };
                                    }
                                    Screen::ReadingMenu => {
                                        screen = match ui::reading_menu_button_at(point.x, point.y)
                                        {
                                            Some(0) => {
                                                nav.handle(NavEvent::Back);
                                                Screen::Shelf
                                            }
                                            Some(1) => {
                                                nav.handle(NavEvent::OpenToc);
                                                open_directory(
                                                    DirectoryOrigin::Reading,
                                                    &sync_service,
                                                    &mut ui_state,
                                                    &mut reading,
                                                )
                                            }
                                            Some(2) => {
                                                device_settings.packed.font_size =
                                                    device_settings.packed.font_size.next();
                                                if let Err(e) =
                                                    settings::save_packed(&device_settings.packed)
                                                {
                                                    log::error!("settings save failed: {e:?}");
                                                }
                                                Screen::ReadingMenu
                                            }
                                            Some(3) => {
                                                nav.handle(NavEvent::OpenSettings);
                                                Screen::Settings
                                            }
                                            _ => Screen::Reading,
                                        };
                                    }
                                    Screen::Confirm { action } => {
                                        screen = handle_confirm_tap(
                                            point.x,
                                            point.y,
                                            action,
                                            &mut display,
                                            wifi_service.as_mut(),
                                            &mut sync_service,
                                            &mut ui_state,
                                            &mut reading,
                                            &mut || {
                                                if let Some(bl) = backlight.as_mut() {
                                                    let _ = bl.off();
                                                }
                                            },
                                            &mut || matches!(t.latest_point(), Some(p) if ui::cancel_button_rect().contains(p.x, p.y)),
                                        );
                                    }
                                    Screen::Directory => {
                                        screen = handle_directory_tap(
                                            point.x,
                                            point.y,
                                            &sync_service,
                                            &mut ui_state,
                                            &mut reading,
                                            &mut nav,
                                        );
                                        // 跳章/返回阅读后刷帧再落书签（同书架口径）。
                                        save_bookmark_after_render = screen == Screen::Reading;
                                    }
                                    Screen::DownloadPrompt => {
                                        screen = handle_download_prompt_tap(
                                            point.x,
                                            point.y,
                                            &mut display,
                                            wifi_service.as_mut(),
                                            &mut sync_service,
                                            &mut ui_state,
                                            &mut reading,
                                            &mut nav,
                                            &mut || matches!(t.latest_point(), Some(p) if ui::cancel_button_rect().contains(p.x, p.y)),
                                        );
                                    }
                                    Screen::Shelf => {
                                        let (layout, _) = reading_layout_now(
                                            device_settings.packed.font_size,
                                            display.as_ref(),
                                        );
                                        screen = handle_shelf_tap(
                                            point.x,
                                            point.y,
                                            &mut display,
                                            wifi_service.as_mut(),
                                            &mut sync_service,
                                            &mut ui_state,
                                            &mut reading,
                                            layout,
                                            &mut nav,
                                        );
                                        // 刷帧后落书签（bookmark 模块顺序口径）：
                                        // 点书打开/返回正在读的书都刷新位置。
                                        save_bookmark_after_render = screen == Screen::Reading;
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
                                    }
                                    Screen::SearchResults => {
                                        screen = handle_results_tap(
                                            point.x,
                                            point.y,
                                            &mut sync_service,
                                            &mut ui_state,
                                        );
                                    }
                                    Screen::Update => {
                                        screen = handle_update_tap(
                                            point.x,
                                            point.y,
                                            &mut display,
                                            wifi_service.as_mut(),
                                            &mut sync_service,
                                            &mut ui_state,
                                            &mut || matches!(t.latest_point(), Some(p) if ui::cancel_button_rect().contains(p.x, p.y)),
                                        );
                                    }
                                    Screen::Settings => {
                                        let tf_tiers = tf_tier_flags(display.as_ref());
                                        screen = handle_settings_tap(
                                            point.x,
                                            point.y,
                                            &mut device_settings,
                                            wifi_service.as_mut(),
                                            &mut sync_service,
                                            &mut nav,
                                            &mut ui_state,
                                            &mut reading,
                                            tf_tiers,
                                        );
                                    }
                                    Screen::PinManage => {
                                        screen = handle_pin_manage_tap(
                                            point.x,
                                            point.y,
                                            &device_settings,
                                            &mut ui_state,
                                        );
                                    }
                                    Screen::PinSetup => {
                                        screen = handle_pin_setup_tap(
                                            point.x,
                                            point.y,
                                            &mut device_settings,
                                            &mut nav,
                                            &mut ui_state,
                                            start.elapsed().as_millis() as u64,
                                        );
                                    }
                                    Screen::Wifi => {
                                        screen = handle_wifi_tap(
                                            point.x,
                                            point.y,
                                            wifi_service.as_mut(),
                                        );
                                    }
                                    Screen::Sync => {
                                        if ui::sync_tap_at(point.x, point.y)
                                            == Some(ui::SyncTap::UsbUpload)
                                        {
                                            screen = Screen::UsbUpload;
                                        } else {
                                            screen = handle_sync_tap(
                                                point.x,
                                                point.y,
                                                wifi_service.as_mut(),
                                                &mut sync_service,
                                            );
                                        }
                                    }
                                    Screen::UsbUpload => {
                                        match ui::upload_tap_at(point.x, point.y) {
                                            Some(ui::UploadTap::Back) => {
                                                screen = Screen::Sync;
                                            }
                                            Some(ui::UploadTap::Start) => {
                                                // 阻塞接收：进度回调重绘传书屏，
                                                // 取消轮询触摸取消键。
                                                ui_state.upload_status =
                                                    "等待电脑发送…".to_string();
                                                render_screen(
                                                    &mut display,
                                                    screen,
                                                    wifi_service.as_ref(),
                                                    &device_settings,
                                                    reading.as_ref(),
                                                    &sync_service,
                                                    &ui_state,
                                                    now_ms,
                                                );
                                                let outcome = {
                                                    let mut last_pct = u64::MAX;
                                                    let mut progress =
                                                        |received: u64, total: u64, name: &str| {
                                                            let pct = (received * 100)
                                                                .checked_div(total)
                                                                .unwrap_or(0);
                                                            if pct != last_pct {
                                                                last_pct = pct;
                                                                if let Some(d) = display.as_mut() {
                                                                    d.render_upload(
                                                                        &format!(
                                                                            "接收《{name}》{pct}%"
                                                                        ),
                                                                        true,
                                                                    );
                                                                    let _ = d.flush_full_frame();
                                                                }
                                                            }
                                                        };
                                                    let mut cancelled = || matches!(t.latest_point(), Some(p) if ui::cancel_button_rect().contains(p.x, p.y));
                                                    upload::run_upload(
                                                        &mut sync_service,
                                                        &mut progress,
                                                        &mut cancelled,
                                                    )
                                                };
                                                ui_state.upload_status = match outcome.chapters {
                                                    Some(n) => {
                                                        format!("{}（{n} 章）", outcome.message)
                                                    }
                                                    None => outcome.message,
                                                };
                                                screen = Screen::UsbUpload;
                                            }
                                            None => {}
                                        }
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
                                                        sync_service.refresh_config(
                                                            service.server_address(),
                                                        );
                                                    } else if let Some(notice) =
                                                        service.server_notice()
                                                    {
                                                        log::info!("server keyboard: {notice}");
                                                    }
                                                }
                                            }
                                        }
                                    }
                                }
                                // 分发后统一渲染一次（原每臂重复 render+
                                // last_redraw 共 17 处）；签名门控使内容
                                // 未变时零流量。熄屏休眠不渲染。
                                if !screen_off {
                                    (tap_render_ms, tap_flush_ms) = render_screen(
                                        &mut display,
                                        screen,
                                        wifi_service.as_ref(),
                                        &device_settings,
                                        reading.as_ref(),
                                        &sync_service,
                                        &ui_state,
                                        start.elapsed().as_millis() as u64,
                                    );
                                }
                                if save_bookmark_after_render {
                                    save_reading_bookmark(reading.as_ref());
                                }
                                last_redraw = Instant::now();
                            }
                            swallow_gesture = false;
                            // 逐段埋点：down_to_tap 含手指按住时长+
                            // 抬起确认（3 空读+30ms），handled 是
                            // Up 分发后处理+渲染+flush。
                            log::info!(
                                "touch x={} y={} screen={tap_screen:?} handled+rendered in {}ms down_to_tap={}ms render={}ms flush={}ms dirty={}px",
                                point.x,
                                point.y,
                                tap_start.elapsed().as_millis(),
                                now_ms.saturating_sub(last_down_ms),
                                tap_render_ms,
                                tap_flush_ms,
                                display.as_ref().map(|d| d.last_dirty_area).unwrap_or(0)
                            );
                        }
                        Some(reader_core::Gesture::LongPress(point)) => {
                            ui_state.pressed = None;
                            if let Some(d) = display.as_mut() {
                                d.clear_pressed();
                            }
                            if !swallow_gesture && screen == Screen::Shelf {
                                let indices =
                                    shelf_visible_indices(&sync_service, ui_state.shelf_tab);
                                if let Some(row) = ui::library_row_at(
                                    point.x,
                                    point.y,
                                    visible_on_page(indices.len(), ui_state.shelf_page),
                                ) {
                                    if let Some(book) = indices
                                        .get(ui_state.shelf_page * ui::LIBRARY_PAGE_ROWS + row)
                                        .and_then(|&index| {
                                            sync_service.shelf_books().get(index).cloned()
                                        })
                                    {
                                        ui_state.pending_delete =
                                            Some((book.book_id.clone(), book.display_title()));
                                        screen = Screen::Confirm {
                                            action: ConfirmAction::DeleteBook,
                                        };
                                        render_screen(
                                            &mut display,
                                            screen,
                                            wifi_service.as_ref(),
                                            &device_settings,
                                            reading.as_ref(),
                                            &sync_service,
                                            &ui_state,
                                            now_ms,
                                        );
                                        last_redraw = Instant::now();
                                    }
                                }
                            }
                        }
                        Some(reader_core::Gesture::Swipe(dir)) => {
                            ui_state.pressed = None;
                            if let Some(d) = display.as_mut() {
                                d.clear_pressed();
                            }
                            if !swallow_gesture {
                                // 阅读左右滑翻页；列表上下滑翻页
                                // （上滑=下一页，下滑=上一页，
                                // 与手机列表习惯一致）。
                                let mut list_delta: i32 = 0;
                                match (screen, dir) {
                                    (Screen::Reading, reader_core::SwipeDir::Left) => {
                                        page_turn = Some(1)
                                    }
                                    (Screen::Reading, reader_core::SwipeDir::Right) => {
                                        page_turn = Some(-1)
                                    }
                                    (_, reader_core::SwipeDir::Up) => list_delta = 1,
                                    (_, reader_core::SwipeDir::Down) => list_delta = -1,
                                    _ => {}
                                }
                                if list_delta != 0 {
                                    match screen {
                                        Screen::Shelf => {
                                            let pages = page_count(
                                                shelf_visible_indices(
                                                    &sync_service,
                                                    ui_state.shelf_tab,
                                                )
                                                .len(),
                                            );
                                            ui_state.shelf_page = ui_state
                                                .shelf_page
                                                .saturating_add_signed(list_delta as isize)
                                                .min(pages - 1);
                                        }
                                        Screen::SearchResults => {
                                            let pages =
                                                page_count(sync_service.search_hits().len());
                                            ui_state.results_page = ui_state
                                                .results_page
                                                .saturating_add_signed(list_delta as isize)
                                                .min(pages - 1);
                                        }
                                        Screen::Directory => {
                                            let local = reading
                                                .as_ref()
                                                .map_or(0, |s| s.local_chapters() as usize);
                                            let pages =
                                                local.div_ceil(ui::DIRECTORY_PAGE_ROWS).max(1);
                                            if let Some(directory) = ui_state.directory.as_mut() {
                                                directory.page = directory
                                                    .page
                                                    .saturating_add_signed(list_delta as isize)
                                                    .min(pages - 1);
                                                directory.notice = None;
                                            }
                                            refresh_directory_rows(
                                                &sync_service,
                                                &mut ui_state,
                                                reading.as_ref(),
                                            );
                                        }
                                        _ => {}
                                    }
                                    render_screen(
                                        &mut display,
                                        screen,
                                        wifi_service.as_ref(),
                                        &device_settings,
                                        reading.as_ref(),
                                        &sync_service,
                                        &ui_state,
                                        now_ms,
                                    );
                                    last_redraw = Instant::now();
                                }
                                log::info!("touch swipe {dir:?} screen={screen:?}");
                            }
                            swallow_gesture = false;
                        }
                        Some(reader_core::Gesture::Up) | Some(reader_core::Gesture::Move(_)) => {
                            if ui_state.pressed.take().is_some() {
                                if let Some(d) = display.as_mut() {
                                    d.clear_pressed();
                                }
                            }
                            swallow_gesture = false;
                        }
                        None => {
                            if edge && screen_off {
                                screen_off = false;
                                if let Some(d) = display.as_mut() {
                                    let _ = d.set_sleep(false);
                                }
                                if let Some(bl) = backlight.as_mut() {
                                    let _ = bl.set_percent(DEFAULT_PERCENT);
                                }
                                screen = Screen::Home;
                                render_screen(
                                    &mut display,
                                    screen,
                                    wifi_service.as_ref(),
                                    &device_settings,
                                    reading.as_ref(),
                                    &sync_service,
                                    &ui_state,
                                    start.elapsed().as_millis() as u64,
                                );
                                last_redraw = Instant::now();
                                log::info!("screen off: INT edge wake");
                            } else if edge {
                                log::info!(
                                    "touch: INT edge but no point (int_edges={})",
                                    t.int_edge_count()
                                );
                            }
                        }
                    }
                }
            }
        }

        // BOOT 键下降沿 = 阅读屏下一页（其它屏不响应，
        // 避免设置/Wi-Fi 屏误触翻页改书签）。
        #[cfg(not(feature = "qemu"))]
        let boot_low = boot_button.is_low();
        #[cfg(feature = "qemu")]
        let boot_low = boot_button.as_ref().map(|b| b.is_low()).unwrap_or(false);
        if boot_low && !boot_was_low && (screen_off || screen_guard.is_off()) {
            // BOOT 唤醒熄屏：同触摸，只亮屏不翻页。
            if screen_off {
                screen_off = false;
                screen = Screen::Home;
            }
            screen_guard.note_activity(start.elapsed().as_millis() as u64);
            idle.note_activity(now_secs);
            log::info!("screen guard: BOOT wake, restoring page");
        } else if boot_low && !boot_was_low && screen == Screen::Reading {
            page_turn = Some(1);
        }
        boot_was_low = boot_low;

        if let Some(dir) = page_turn {
            idle.note_activity(now_secs);
            screen_guard.note_activity(start.elapsed().as_millis() as u64);
            let moved = turn_page(dir, &mut reading, &sync_service);
            // 本地读完且远端还有：弹下载提醒屏（不自动
            // 联网，用户点选下载路才走同步更新流程）。
            if screen == Screen::Reading
                && reading
                    .as_ref()
                    .is_some_and(|session| session.download_prompt().is_some())
            {
                if let Some(session) = reading.as_ref() {
                    log::info!(
                        "reading: download prompt book={} local={} remote={:?}",
                        session.book_id(),
                        session.local_chapters(),
                        session.remote_chapters()
                    );
                }
                screen = Screen::DownloadPrompt;
            }
            // 顺序（方案书 §5.3/§5.4）：先整帧刷新，后写书签 commit。
            render_screen(
                &mut display,
                screen,
                wifi_service.as_ref(),
                &device_settings,
                reading.as_ref(),
                &sync_service,
                &ui_state,
                start.elapsed().as_millis() as u64,
            );
            last_redraw = Instant::now();
            if moved {
                save_reading_bookmark(reading.as_ref());
            }
        }

        // 防烧屏熄屏判定与驱动。下载/同步进行中 busy 冻结
        // 计时不熄屏（同步/更新本身是阻塞调用、主循环不在
        // 这里跑，busy 是双保险：状态 Running 时绝不熄）。
        if screen_off {
            // 手动熄屏休眠拥有这段空闲（light sleep 轮询在
            // 上方），自动熄屏计时冻结；唤醒后 tick 见
            // Off->On 做 SLPOUT+重绘+背光恢复。
            screen_phase = reader_core::ScreenPhase::Off;
        } else {
            let busy = sync_service.state().is_running();
            let phase = screen_guard.tick(
                start.elapsed().as_millis() as u64,
                device_settings.packed.screen_timeout,
                NORMAL_BACKLIGHT_PERMILLE,
                busy,
            );
            match phase {
                reader_core::ScreenPhase::On => {
                    if screen_phase == reader_core::ScreenPhase::Off {
                        // 唤醒：SLPOUT（GRAM 保持）→ 重绘原页
                        // （门控基线已作废，必重绘）→ 背光恢复。
                        // 书签位置未变、无需落盘，唤醒回原页。
                        if let Some(display) = display.as_mut() {
                            if let Err(e) = display.set_sleep(false) {
                                log::warn!("screen guard: SLPOUT failed: {e:?} (backlight only)");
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
                            start.elapsed().as_millis() as u64,
                        );
                        last_redraw = Instant::now();
                        log::info!("screen guard: screen on (wake)");
                    }
                    if screen_phase != reader_core::ScreenPhase::On {
                        if let Some(bl) = backlight.as_mut() {
                            if let Err(e) = bl.set_permille(NORMAL_BACKLIGHT_PERMILLE) {
                                log::error!("screen guard: backlight restore failed: {e:?}");
                            }
                        }
                    }
                }
                reader_core::ScreenPhase::Dimming { permille } => {
                    if let Some(bl) = backlight.as_mut() {
                        if bl.permille() != permille {
                            if let Err(e) = bl.set_permille(permille) {
                                log::error!("screen guard: dim failed: {e:?}");
                            }
                        }
                    }
                    if !matches!(screen_phase, reader_core::ScreenPhase::Dimming { .. }) {
                        log::info!(
                            "screen guard: dimming (timeout {:?}, touch to stay awake)",
                            device_settings.packed.screen_timeout
                        );
                    }
                }
                reader_core::ScreenPhase::Off => {
                    if screen_phase != reader_core::ScreenPhase::Off {
                        // 熄屏：先落书签保险（位置本已在翻页时
                        // 落盘，这里再 commit 一次防异常路径）+
                        // 电量估计落盘，再关背光、SLPIN。
                        save_reading_bookmark(reading.as_ref());
                        if let Err(e) = settings::save_battery(&device_settings.battery) {
                            log::error!("screen guard: battery persist failed: {e:?}");
                        }
                        if let Some(bl) = backlight.as_mut() {
                            let _ = bl.off();
                        }
                        if let Some(display) = display.as_mut() {
                            if let Err(e) = display.set_sleep(true) {
                                // 旧板/QEMU 无 SLPIN 路径：背光关
                                // 已防残影，日志明示不冒充。
                                log::warn!(
                                    "screen guard: SLPIN unavailable: {e:?} (backlight off only)"
                                );
                            }
                        }
                        log::info!(
                            "screen guard: screen off (timeout {:?}, touch/BOOT to wake)",
                            device_settings.packed.screen_timeout
                        );
                    }
                }
            }
            screen_phase = phase;
        }

        // 空闲状态机：骨架阶段只判定+日志，SLEEP_ENABLED 打开后真睡。
        // 熄屏期间不进睡眠判定（熄屏保护拥有这段空闲，触摸
        // 轮询唤醒不依赖 INT；睡眠分支实测后再谈叠加）。
        match if screen_guard.is_off() {
            ReaderAction::StayAwake
        } else {
            idle.tick(now_secs)
        } {
            ReaderAction::StayAwake => {}
            ReaderAction::EnterLightSleep => {
                if SLEEP_ENABLED {
                    // 入睡前落盘估计，唤醒后按实际睡眠时长
                    // 以 LightSleep 电流记账（主循环 tick 在
                    // 睡眠期间不跑，不会重复计 Active）。
                    if let Err(e) = settings::save_battery(&device_settings.battery) {
                        log::error!("battery estimate persist before sleep failed: {e:?}");
                    }
                    let sleep_start = Instant::now();
                    match power::enter_light_sleep(WAKE_BRANCH) {
                        Ok(cause) => {
                            device_settings.battery.accumulate_ms(
                                reader_core::PowerState::LightSleep,
                                sleep_start.elapsed().as_millis() as u64,
                            );
                            log::info!("light sleep wake: {cause:?}");
                            idle.note_activity(start.elapsed().as_secs());
                        }
                        Err(e) => log::error!("light sleep failed: {e:?}"),
                    }
                    last_tick = Instant::now();
                }
            }
            ReaderAction::EnterDeepSleep => {
                if SLEEP_ENABLED {
                    // 入睡前：存书签 + 关背光（不发 Sleep In，
                    // 禁止 Deep Standby，见 power 模块头）。
                    save_reading_bookmark(reading.as_ref());
                    // 电量估计落盘：深睡时长无 RTC 无法在
                    // 唤醒后追记（功放静态约 13mA 的消耗会
                    // 低估），真机有 RTC/唤醒计时后再补记。
                    if let Err(e) = settings::save_battery(&device_settings.battery) {
                        log::error!("battery estimate persist before deep sleep failed: {e:?}");
                    }
                    // 冷却剩余落盘：深睡时间不抵扣冷却。
                    persist_lockout(
                        &ui_state,
                        &mut device_settings,
                        start.elapsed().as_millis() as u64,
                    );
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

        // INT 驱动早醒：20ms 节拍切 2ms 片，INT 边沿到达
        // 立刻进下一圈读触摸（INT->poll 最坏约 2ms）；
        // 无边沿时节拍不变，轮询兜底照常。
        let busy_us = loop_start.elapsed().as_micros() as u64;
        let sleep_start = Instant::now();
        // 采样队列有积压（渲染阻塞期间入队）时不睡，
        // 快速排空；否则 2ms 切片等 INT 边沿早醒。
        if !touch.as_ref().is_some_and(|t| t.has_pending()) {
            for _ in 0..10 {
                // vTaskDelay 阻塞而非 std sleep(2ms) 忙等：
                // 后者在 100Hz tick 下占满 CPU 饿死 IDLE0
                // 触发 task_wdt（与采样线程同病，真机）。
                util::freertos_delay_ms(2);
                if touch.as_mut().is_some_and(|t| t.int_edge_pending()) {
                    break;
                }
            }
        }
        // FPS/CPU overlay：500ms 采样只推右下角小窗口；
        // 熄屏/休眠不刷（屏已关，刷了也看不见还费电）。
        if !screen_off && !screen_guard.is_off() {
            if let Some(d) = display.as_mut() {
                d.set_perf_enabled(device_settings.packed.perf_overlay);
                d.perf_tick(busy_us, sleep_start.elapsed().as_micros() as u64);
            }
        }
    }
}

/// 当前字号档位 + TF 字库齐备情况 → 阅读版式与是否降级。
/// display 未建成（无头降级）时按无 TF 处理：20/24 档
/// 回退 16px 分页，档位保留。
fn reading_layout_now(
    tier: reader_core::FontSize,
    display: Option<&display::Display>,
) -> (reader_core::LayoutConfig, bool) {
    let has_tf = display.is_some_and(|d| d.fonts.has_tf_tier(tier.px()));
    reader_core::reading_layout_for_tier(tier, has_tf)
}

/// TF 三档字库齐备标记（index = FontSize 档位序），设置页
/// 改档位时算新档位版式/降级用。
fn tf_tier_flags(display: Option<&display::Display>) -> [bool; 3] {
    reader_core::FontSize::ALL.map(|tier| display.is_some_and(|d| d.fonts.has_tf_tier(tier.px())))
}

/// 非阅读屏内容签名：把 render_screen 即将画的这一帧的
/// 全部可见决定因素逐项喂给签名构建器（口径见
/// reader-core redraw 模块头）。阅读屏返回 None 不门控。
///
/// 审计口径（与 display.rs 各 render_* 入参逐项对表，
/// 2026-12-26）：公共项 = 屏名 + 深色模式（主题）+ 电量
/// 百分比（顶栏）+ TF 字库档位齐备情况（字形选择/空状态
/// 文案/降级标注）；各屏再加其渲染入参。宁多勿漏：
/// 不可见字段混入只多画一帧，可见字段漏掉会停在旧画面。
/// 明确排除的不可见项：DirectoryState.origin（返回路径）、
/// ServerKeyboard.return_to（返回目标）、密码明文（掩码时
/// 只喂圆点数，见 write_text_input_visible）、书架/结果
/// 列表的非可见页行（只喂总数+钳制页码+可见行，翻页或
/// 总数变化签名必变）。
#[allow(clippy::too_many_arguments)] // 与 render_screen 同一组状态借用
fn screen_signature(
    display: &display::Display,
    screen: Screen,
    wifi_service: Option<&wifi::WifiService>,
    device_settings: &settings::Settings,
    reading: Option<&ReadingSession>,
    sync_service: &sync::SyncService,
    ui_state: &UiState,
    now_ms: u64,
) -> Option<reader_core::FrameSignature> {
    use reader_core::SignatureBuilder;
    let mut sig = SignatureBuilder::new();
    // 公共项：主题/顶栏电量/字库（每个 render_* 都用）。
    sig.write_bool(device_settings.packed.dark_mode);
    sig.write_opt_u64(device_settings.battery.percent().map(u64::from));
    sig.write_usize(display.fonts.tf_tier_count());
    for tier in reader_core::FontSize::ALL {
        sig.write_bool(display.fonts.has_tf_tier(tier.px()));
    }
    match screen {
        Screen::Reading => return None,
        Screen::Lock => {
            sig.tag("lock");
            sig.write_usize(ui_state.pin_gate.entered());
            sig.write_opt_str(ui_state.lock_error.as_deref());
            // 冷却倒计时按显示的整秒喂（ceil，与渲染同式）。
            let remaining_ms = ui_state.pin_gate.remaining_lockout_ms(now_ms);
            sig.write_opt_u64((remaining_ms > 0).then(|| remaining_ms.div_ceil(1000)));
        }
        Screen::Home => sig.tag("home"),
        Screen::Placeholder(app) => {
            sig.tag("placeholder");
            sig.write_u64(app as u64);
        }
        Screen::Directory => match (reading, ui_state.directory.as_ref()) {
            (Some(session), Some(directory)) => {
                sig.tag("directory");
                sig.write_str(session.book_title());
                sig.write_u64(u64::from(session.local_chapters()));
                sig.write_opt_u64(session.remote_chapters().map(u64::from));
                sig.write_u64(u64::from(session.chapter_index()));
                sig.write_u64(match directory.mode {
                    ui::DirectoryMode::List => 0,
                    ui::DirectoryMode::Jump => 1,
                });
                sig.write_usize(directory.page);
                sig.write_usize(directory.rows.len());
                for row in &directory.rows {
                    sig.write_u64(u64::from(row.chapter_index));
                    sig.write_str(&row.title);
                }
                sig.write_str(&directory.input.text());
                sig.write_opt_str(directory.notice.as_deref());
            }
            _ => sig.tag("reading-empty"),
        },
        Screen::DownloadPrompt => match reading {
            Some(session) => {
                sig.tag("download-prompt");
                sig.write_str(session.book_title());
                match session.download_prompt() {
                    None => sig.write_bool(false),
                    Some(prompt) => {
                        sig.write_bool(true);
                        sig.write_u64(u64::from(prompt.local_chapters));
                        sig.write_u64(u64::from(prompt.remote_chapters));
                    }
                }
            }
            None => sig.tag("reading-empty"),
        },
        Screen::Shelf => {
            sig.tag("shelf");
            sig.write_bool(ui_state.shelf_tab == ui::ShelfTab::Local);
            let books = sync_service.shelf_books();
            let indices = shelf_visible_indices(sync_service, ui_state.shelf_tab);
            let pages = indices.len().div_ceil(ui::LIBRARY_PAGE_ROWS).max(1);
            let page = ui_state.shelf_page.min(pages - 1);
            sig.write_usize(indices.len());
            sig.write_usize(page);
            sig.write_opt_str(
                ui_state
                    .shelf_notice
                    .as_deref()
                    .or_else(|| sync_service.shelf_notice()),
            );
            for book in indices
                .iter()
                .skip(page * ui::LIBRARY_PAGE_ROWS)
                .take(ui::LIBRARY_PAGE_ROWS)
                .map(|&i| &books[i])
            {
                sig.write_str(&book.book_id);
                sig.write_str(&book.title);
                sig.write_opt_str(book.author.as_deref());
                sig.write_u64(u64::from(book.local_latest_chapter));
                sig.write_opt_u64(book.remote_latest_chapter.map(u64::from));
            }
        }
        Screen::Search => {
            sig.tag("search");
            sig.write_text_input_visible(&ui_state.search_input);
            sig.write_pinyin_ime_visible(&ui_state.ime);
            sig.write_opt_str(ui_state.search_notice.as_deref());
        }
        Screen::SearchResults => {
            sig.tag("search-results");
            let hits = sync_service.search_hits();
            let pages = hits.len().div_ceil(ui::LIBRARY_PAGE_ROWS).max(1);
            let page = ui_state.results_page.min(pages - 1);
            sig.write_str(sync_service.search_query());
            sig.write_usize(hits.len());
            sig.write_usize(page);
            sig.write_opt_str(ui_state.results_notice.as_deref());
            for hit in hits
                .iter()
                .skip(page * ui::LIBRARY_PAGE_ROWS)
                .take(ui::LIBRARY_PAGE_ROWS)
            {
                sig.write_str(&hit.book_id);
                sig.write_str(&hit.title);
                sig.write_opt_str(hit.author.as_deref());
                sig.write_opt_u64(hit.word_count);
                sig.write_opt_u64(hit.chapter_count);
                // 「已在书架」高亮/标签由书架成员决定。
                sig.write_bool(
                    sync_service
                        .shelf_books()
                        .iter()
                        .any(|book| book.book_id == hit.book_id),
                );
            }
        }
        Screen::Update => {
            sig.tag("update");
            sig.write_str(sync_service.update_headline());
            sig.write_str(sync_service.update_detail());
            sig.write_bool(sync_service.update_failed());
        }
        Screen::Settings => {
            sig.tag("settings");
            let wifi_label = match wifi_service {
                None => "Wi-Fi 不可用".to_string(),
                Some(service) => service
                    .flow()
                    .connected_ssid()
                    .map(|ssid| format!("已连接 {ssid}"))
                    .unwrap_or_else(|| "未连接".to_string()),
            };
            write_settings_visible(
                &mut sig,
                display,
                device_settings,
                &wifi_label,
                wifi_service.and_then(|service| service.server_address()),
                sync_service,
                ui_state.settings_notice.as_deref(),
            );
        }
        Screen::Power => sig.tag("power"),
        Screen::PinManage => sig.tag("pin-manage"),
        Screen::PinSetup => {
            sig.tag("pin-setup");
            let (prompt, entered) = match ui_state.pin_setup.as_ref() {
                Some(setup) => (pin_setup_prompt(setup.stage()), setup.entered()),
                None => ("输入四位数 PIN", 0),
            };
            sig.write_str(prompt);
            sig.write_usize(entered);
            sig.write_opt_str(ui_state.pin_setup_error.as_deref());
        }
        Screen::Wifi => match wifi_service {
            Some(service) => {
                sig.tag("wifi");
                sig.write_wifi_flow_visible(service.flow());
            }
            // 无 Wi-Fi 服务时 Wifi 屏渲染的是设置页（见
            // render_screen），签名按设置页可见项喂，屏名
            // 标签仍区分两屏、切换必重绘。
            None => {
                sig.tag("wifi-unavailable-settings");
                write_settings_visible(
                    &mut sig,
                    display,
                    device_settings,
                    "Wi-Fi 不可用",
                    None,
                    sync_service,
                    ui_state.settings_notice.as_deref(),
                );
            }
        },
        Screen::UsbUpload => {
            sig.tag("usb-upload");
            sig.write_opt_str(Some(ui_state.upload_status.as_str()));
        }
        Screen::Sync => {
            sig.tag("sync");
            write_sync_state_visible(&mut sig, sync_service.state());
            sig.write_opt_str(sync_service.notice());
        }
        Screen::ReadingMenu => {
            sig.tag("reading-menu");
            sig.write_usize(device_settings.packed.font_size.index());
            sig.write_u64(u64::from(reading.map(|r| r.chapter_index()).unwrap_or(0)));
        }
        Screen::Confirm { action } => {
            sig.tag("confirm");
            sig.write_usize(action as usize);
            sig.write_opt_str(
                ui_state
                    .pending_delete
                    .as_ref()
                    .map(|(_, title)| title.as_str()),
            );
        }
        Screen::ServerKeyboard { .. } => {
            match wifi_service.and_then(|service| service.server_keyboard()) {
                Some(keyboard) => {
                    sig.tag("server-keyboard");
                    sig.write_text_input_visible(keyboard);
                    sig.write_opt_str(wifi_service.and_then(|s| s.server_notice()));
                }
                None => sig.tag("reading-empty"),
            }
        }
    }
    if let Some((x, y)) = ui_state.pressed {
        sig.write_usize(usize::from(x));
        sig.write_usize(usize::from(y));
    }
    Some(sig.finish())
}

/// 设置页可见项（Settings 屏与 Wifi 无服务回退共用，
/// 与 render_settings 入参逐项对应；sync 行文案由
/// SyncState 确定性生成，喂状态本身等价）。
fn write_settings_visible(
    sig: &mut reader_core::SignatureBuilder,
    display: &display::Display,
    device_settings: &settings::Settings,
    wifi_label: &str,
    server: Option<&str>,
    sync_service: &sync::SyncService,
    notice: Option<&str>,
) {
    sig.write_str(pin_setting_label(device_settings));
    sig.write_str(wake_setting_label(device_settings));
    sig.write_usize(device_settings.packed.font_size.index());
    sig.write_bool(
        device_settings
            .packed
            .font_size
            .is_degraded(display.fonts.has_tf_tier(device_settings.packed.font_px())),
    );
    sig.write_usize(device_settings.packed.screen_timeout.index());
    sig.write_str(wifi_label);
    sig.write_u64(u64::from(device_settings.packed.wifi_scan_timeout_secs));
    sig.write_opt_str(server);
    write_sync_state_visible(sig, sync_service.state());
    sig.write_bool(device_settings.packed.dark_mode);
    sig.write_bool(device_settings.packed.perf_overlay);
    sig.write_opt_str(notice);
}

/// 同步状态可见投影：render_sync 横幅与设置页同步行
/// 文案（SyncState::message）用到的全部字段。
fn write_sync_state_visible(
    sig: &mut reader_core::SignatureBuilder,
    state: &sync_client::SyncState,
) {
    use sync_client::SyncState;
    match state {
        SyncState::Idle => sig.tag("sync-idle"),
        SyncState::Running { stage } => {
            sig.tag("sync-running");
            sig.write_str(stage.label());
        }
        SyncState::Done(summary) => {
            sig.tag("sync-done");
            sig.write_usize(summary.shelf.len());
            sig.write_usize(summary.adopted.len());
            sig.write_usize(summary.kept_local);
            sig.write_usize(summary.titles_enriched);
            sig.write_usize(summary.titles_missing);
        }
        SyncState::Failed { stage, message } => {
            sig.tag("sync-failed");
            sig.write_str(stage.label());
            sig.write_str(message);
        }
    }
}

/// 按当前屏渲染真文字界面并整帧刷新（字库见 font 模块：
/// TF 三档为主、内置 16px 兜底）。参数是各屏渲染所需的
/// 状态借用集合，拆结构体只会多一层转发，故放行参数个数。
#[allow(clippy::too_many_arguments)]
fn render_screen(
    display: &mut Option<display::Display>,
    screen: Screen,
    wifi_service: Option<&wifi::WifiService>,
    device_settings: &settings::Settings,
    reading: Option<&ReadingSession>,
    sync_service: &sync::SyncService,
    ui_state: &UiState,
    now_ms: u64,
) -> (u64, u64) {
    // 返回 (软件渲染 ms, flush ms) 供触摸延迟埋点；
    // 签名门控跳过时 (0, 0)。
    let Some(display) = display.as_mut() else {
        return (0, 0);
    };
    let render_start = Instant::now();
    // 渲染+flush 期间钉 CPU 240MHz（DFS 无 lock 时停在
    // 80MHz，整屏渲染半速是点按延迟主因之一）。
    let _boost = power::CpuBoost::acquire();
    // 主题真相源在 settings：每次渲染前同步，设置页切换
    // 后紧接着的 render_screen 即以新主题重绘。
    display.set_dark_mode(device_settings.packed.dark_mode);
    display.set_battery_percent(device_settings.battery.percent());
    display.set_perf_enabled(device_settings.packed.perf_overlay);
    // 非阅读屏签名门控：签名与已上屏帧相同说明这一帧逐
    // 像素相同，跳过渲染+flush。阅读屏不门控（翻页/横幅
    // 由点按直接驱动，签名为 None 照常画，render_reading
    // 入口已 invalidate 门控基线，回非阅读屏必重绘）。
    let signature = screen_signature(
        display,
        screen,
        wifi_service,
        device_settings,
        reading,
        sync_service,
        ui_state,
        now_ms,
    );
    if let Some(signature) = signature {
        if !display.redraw_needed(signature) {
            return (0, 0);
        }
    }
    match screen {
        Screen::Lock => {
            let remaining_ms = ui_state.pin_gate.remaining_lockout_ms(now_ms);
            display.render_lock(
                ui_state.pin_gate.entered(),
                ui_state.lock_error.as_deref(),
                (remaining_ms > 0).then(|| remaining_ms.div_ceil(1000)),
                0,
            );
        }
        Screen::Home => display.render_home(),
        Screen::Placeholder(app) => display.render_placeholder(app),
        Screen::Power => display.render_power(),
        Screen::Reading => match reading {
            Some(session) => {
                let tier = device_settings.packed.font_size;
                let degraded = tier
                    .is_degraded(display.fonts.has_tf_tier(tier.px()))
                    .then_some(tier);
                display.render_reading(session, degraded)
            }
            None => display.render_reading_empty(),
        },
        Screen::ReadingMenu => {
            let progress = match reading {
                Some(session) => format!(
                    "进度：第 {} 章 · 本地 {} 章 / 远端 {} 章",
                    session.chapter_index() + 1,
                    session.local_chapters(),
                    session
                        .remote_chapters()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| "--".to_string())
                ),
                None => "进度：未打开书籍".to_string(),
            };
            display.render_reading_menu(
                &progress,
                &format!("{}px", device_settings.packed.font_px()),
            );
        }
        Screen::Confirm { action } => {
            let (title, detail, label) = match action {
                ConfirmAction::ForceAll => (
                    "强制下载全部？",
                    "不受每本 100 章上限，可能下载很久",
                    "确认强制全下",
                ),
                ConfirmAction::PowerOff => (
                    "确认关机？",
                    "深睡无唤醒源，RESET 或拔插 USB 开机",
                    "确认关机",
                ),
                ConfirmAction::DeleteBook => {
                    ("删除这本书？", "只移出书架，章节文件保留在卡上", "确认删除")
                }
            };
            let detail = match (&action, &ui_state.pending_delete) {
                (ConfirmAction::DeleteBook, Some((_, title))) => {
                    format!("《{title}》移出书架，章节文件保留")
                }
                _ => detail.to_string(),
            };
            display.render_confirm(title, &detail, label);
        }
        Screen::Directory => match (reading, ui_state.directory.as_ref()) {
            (Some(session), Some(directory)) => display.render_directory(
                session,
                directory.mode,
                directory.page,
                &directory.rows,
                &directory.input.text(),
                directory.notice.as_deref(),
            ),
            _ => display.render_reading_empty(),
        },
        Screen::DownloadPrompt => match reading {
            Some(session) => display.render_download_prompt(session),
            None => display.render_reading_empty(),
        },
        Screen::Shelf => display.render_shelf(
            sync_service.shelf_books(),
            ui_state.shelf_tab,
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
            search_precondition(wifi_service, sync_service),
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
            false,
        ),
        Screen::Settings => {
            // 服务不存在（QEMU 无射频/事件循环初始化失败）
            // 与「未连接」分开写：行上先明示不可用，点按
            // 再出横幅说明，不让用户以为只是没连上。
            let wifi_label = match wifi_service {
                None => "Wi-Fi 不可用".to_string(),
                Some(service) => service
                    .flow()
                    .connected_ssid()
                    .map(|ssid| format!("已连接 {ssid}"))
                    .unwrap_or_else(|| "未连接".to_string()),
            };
            display.render_settings(
                pin_setting_label(device_settings),
                wake_setting_label(device_settings),
                device_settings.packed.font_size,
                device_settings
                    .packed
                    .font_size
                    .is_degraded(display.fonts.has_tf_tier(device_settings.packed.font_px())),
                device_settings.packed.screen_timeout,
                &wifi_label,
                device_settings.packed.wifi_scan_timeout_secs,
                wifi_service.and_then(|service| service.server_address()),
                &sync_service.state().message(),
                device_settings.packed.dark_mode,
                device_settings.packed.perf_overlay,
                ui_state.settings_notice.as_deref(),
            );
        }
        Screen::PinManage => display.render_pin_manage(),
        Screen::PinSetup => {
            let (prompt, entered) = match ui_state.pin_setup.as_ref() {
                Some(setup) => (pin_setup_prompt(setup.stage()), setup.entered()),
                None => ("输入四位数 PIN", 0),
            };
            display.render_pin_setup(prompt, entered, ui_state.pin_setup_error.as_deref());
        }
        Screen::Wifi => match wifi_service {
            Some(service) => display.render_wifi(service.flow()),
            None => display.render_settings(
                pin_setting_label(device_settings),
                wake_setting_label(device_settings),
                device_settings.packed.font_size,
                device_settings
                    .packed
                    .font_size
                    .is_degraded(display.fonts.has_tf_tier(device_settings.packed.font_px())),
                device_settings.packed.screen_timeout,
                "Wi-Fi 不可用",
                device_settings.packed.wifi_scan_timeout_secs,
                None,
                &sync_service.state().message(),
                device_settings.packed.dark_mode,
                device_settings.packed.perf_overlay,
                ui_state.settings_notice.as_deref(),
            ),
        },
        Screen::Sync => display.render_sync(sync_service.state(), sync_service.notice()),
        Screen::UsbUpload => display.render_upload(&ui_state.upload_status, false),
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
    if screen.back_target().is_some() {
        display.draw_back_overlay();
    }
    if let Some((x, y)) = ui_state.pressed {
        display.draw_pressed(x, y);
    }
    display.draw_perf_overlay();
    let render_ms = render_start.elapsed().as_millis() as u64;
    match display.flush_full_frame() {
        Ok(()) => {
            // flush 成功才记账：失败时基线保持失效，下一
            // 周期签名比对必然重试，不把失败帧当已上屏。
            if let Some(signature) = signature {
                display.mark_redrawn(signature);
            }
        }
        Err(e) => log::error!("frame flush failed: {e:?}"),
    }
    (render_ms, display.last_flush_ms)
}

fn pin_setting_label(device_settings: &settings::Settings) -> &'static str {
    if device_settings
        .pin_hash
        .and_then(PinCredential::unpack)
        .is_some()
    {
        "已设置（点按更改或关闭）"
    } else {
        "未设置（点按设置，开机直达主屏）"
    }
}

fn wake_setting_label(device_settings: &settings::Settings) -> &'static str {
    match device_settings.wake_target {
        settings::WakeTarget::ReadingPage => "回阅读页（默认，点按切换）",
        settings::WakeTarget::LockScreen => "回锁屏（点按切换）",
    }
}

fn pin_setup_prompt(stage: PinSetupStage) -> &'static str {
    match stage {
        PinSetupStage::VerifyOld => "输入当前 PIN",
        PinSetupStage::EnterNew => "输入新 PIN",
        PinSetupStage::ConfirmNew => "再次输入新 PIN 确认",
    }
}

/// 把 PinGate 的冷却状态落盘（输错/输对立即、冷却期每秒、
/// 进深睡前）。重启不能绕过冷却靠这一步。
fn persist_lockout(ui_state: &UiState, device_settings: &mut settings::Settings, now_ms: u64) {
    let state = ui_state.pin_gate.lockout_state(now_ms);
    device_settings.pin_lock = state;
    if let Err(e) = settings::save_pin_lock(state) {
        log::error!("settings: save pin lockout failed: {e:?} (cooldown may not survive reboot)");
    }
}

/// 锁屏点按：数字键盘喂 PinGate。输对进主屏并清错误计数；
/// 输错圆点抖动 + 清空 + 红字，计数与冷却立即落盘；冷却期
/// 键盘置灰、点按只刷新倒计时。输满四位自动校验，无确认键。
fn handle_lock_tap(
    x: u16,
    y: u16,
    display: &mut Option<display::Display>,
    nav: &mut Nav,
    ui_state: &mut UiState,
    device_settings: &mut settings::Settings,
    now_ms: u64,
) -> Screen {
    let Some(key) = ui::pin_key_at("清空", x, y) else {
        return Screen::Lock;
    };
    match ui_state.pin_gate.press(key, now_ms) {
        PinOutcome::Unlock => {
            ui_state.lock_error = None;
            persist_lockout(ui_state, device_settings, now_ms);
            log::info!("lock: PIN accepted, entering home");
            Screen::from_nav(nav.handle(NavEvent::UnlockSucceeded).screen)
        }
        PinOutcome::ShakeAndClear {
            failures,
            cooldown_ms,
        } => {
            ui_state.lock_error = Some(String::from("密码错误，请重试"));
            persist_lockout(ui_state, device_settings, now_ms);
            log::warn!("lock: wrong PIN (failures={failures} cooldown_ms={cooldown_ms})");
            // 圆点抖动两帧：右移、左移，调用方随后重绘归位。
            if let Some(d) = display.as_mut() {
                for offset in [ui::PIN_SHAKE_AMPLITUDE_PX, -ui::PIN_SHAKE_AMPLITUDE_PX] {
                    d.render_lock(
                        0,
                        ui_state.lock_error.as_deref(),
                        (cooldown_ms > 0).then(|| cooldown_ms.div_ceil(1000)),
                        offset,
                    );
                    let _ = d.flush_full_frame();
                    std::thread::sleep(Duration::from_millis(70));
                }
            }
            Screen::Lock
        }
        PinOutcome::LockedOut { remaining_ms } => {
            log::info!("lock: keypad disabled, cooldown remaining_ms={remaining_ms}");
            Screen::Lock
        }
        PinOutcome::Editing => {
            ui_state.lock_error = None;
            Screen::Lock
        }
        PinOutcome::Ignored => Screen::Lock,
    }
}

/// 主屏点按：电子书进书架、占位格进「敬请期待」页
/// （流转判定在 Nav，注册表 placeholder 标志决定去向）。
fn handle_home_tap(x: u16, y: u16, nav: &mut Nav, sync_service: &mut sync::SyncService) -> Screen {
    if ui::home_power_rect().contains(x, y) {
        return Screen::Power;
    }
    match ui::home_app_at(x, y) {
        Some(app) => {
            let outcome = nav.handle(NavEvent::OpenApp(app));
            if matches!(outcome.screen, reader_core::nav::Screen::Ebook(_)) {
                // 进书架前重扫 TF 卡本地 txt：新拷的书
                // 不用重启就能看到（已导入的自动跳过）。
                sync_service.scan_and_import_local_books();
            }
            log::info!("home: open {app:?} -> {:?}", outcome.screen);
            Screen::from_nav(outcome.screen)
        }
        None => Screen::Home,
    }
}

/// PIN 管理页点按：更改/关闭进 PinSetup 流程（先验旧 PIN），
/// 返回回设置。凭证解包失败时按未设置处理、直接回设置。
fn handle_pin_manage_tap(
    x: u16,
    y: u16,
    device_settings: &settings::Settings,
    ui_state: &mut UiState,
) -> Screen {
    let credential = device_settings.pin_hash.and_then(PinCredential::unpack);
    match (ui::pin_manage_button_at(x, y), credential) {
        (Some(0), Some(credential)) => {
            ui_state.pin_setup = Some(PinSetup::change(credential));
            ui_state.pin_setup_error = None;
            Screen::PinSetup
        }
        (Some(1), Some(credential)) => {
            ui_state.pin_setup = Some(PinSetup::clear(credential));
            ui_state.pin_setup_error = None;
            Screen::PinSetup
        }
        _ => Screen::Settings,
    }
}

/// PIN 设置流程点按：数字键盘喂 PinSetup。完成/关闭时把
/// 凭证（只存 hash）与 packed 镜像一起落盘并同步 Nav/Gate；
/// 取消放弃回设置、什么都不改。
fn handle_pin_setup_tap(
    x: u16,
    y: u16,
    device_settings: &mut settings::Settings,
    nav: &mut Nav,
    ui_state: &mut UiState,
    now_ms: u64,
) -> Screen {
    let Some(key) = ui::pin_key_at("取消", x, y) else {
        return Screen::PinSetup;
    };
    let Some(setup) = ui_state.pin_setup.as_mut() else {
        return Screen::Settings;
    };
    match setup.press(key) {
        PinSetupOutcome::Editing | PinSetupOutcome::StageChanged(_) => {
            ui_state.pin_setup_error = None;
            Screen::PinSetup
        }
        PinSetupOutcome::Ignored => Screen::PinSetup,
        PinSetupOutcome::WrongOldPin { attempts } => {
            ui_state.pin_setup_error = Some(format!("当前 PIN 错误（第 {attempts} 次）"));
            Screen::PinSetup
        }
        PinSetupOutcome::Mismatch => {
            ui_state.pin_setup_error = Some(String::from("两次输入不一致，请重新输入"));
            Screen::PinSetup
        }
        PinSetupOutcome::Completed(credential) => {
            ui_state.pin_setup = None;
            ui_state.pin_setup_error = None;
            device_settings.pin_hash = Some(credential.pack());
            device_settings.packed.pin_enabled = true;
            if let Err(e) = settings::save_pin_hash(credential.pack()) {
                log::error!("settings: save PIN hash failed: {e:?} (PIN will not survive reboot)");
            }
            if let Err(e) = settings::save_packed(&device_settings.packed) {
                log::error!("settings: save packed after PIN set failed: {e:?}");
            }
            nav.set_pin_enabled(true);
            ui_state.pin_gate = PinGate::new(credential);
            persist_lockout(ui_state, device_settings, now_ms);
            log::info!("settings: lock PIN set/changed");
            Screen::Settings
        }
        PinSetupOutcome::Cleared => {
            ui_state.pin_setup = None;
            ui_state.pin_setup_error = None;
            device_settings.pin_hash = None;
            device_settings.packed.pin_enabled = false;
            if let Err(e) = settings::clear_pin_hash() {
                log::error!("settings: clear PIN hash failed: {e:?} (PIN may return after reboot)");
            }
            if let Err(e) = settings::save_packed(&device_settings.packed) {
                log::error!("settings: save packed after PIN clear failed: {e:?}");
            }
            nav.set_pin_enabled(false);
            ui_state.pin_gate = PinGate::disabled();
            persist_lockout(ui_state, device_settings, now_ms);
            log::info!("settings: lock PIN cleared (boot goes straight home)");
            Screen::Settings
        }
        PinSetupOutcome::Cancelled => {
            ui_state.pin_setup = None;
            ui_state.pin_setup_error = None;
            Screen::Settings
        }
    }
}

/// 设置屏点按：PIN 行进设置/管理流程，深睡唤醒行切换目标，
/// 字号行三段直选/标题循环并重排已打开的书，
/// Wi-Fi 行进 Wi-Fi 屏（不自动扫描），
/// 扫描时长行左半减小/右半增大档位并落盘，服务器行进
/// 键盘，行外区域回阅读屏。返回下一屏。
#[allow(clippy::too_many_arguments)] // 参数即 main 持有的服务集合，同 handle_shelf_tap 口径
fn handle_settings_tap(
    x: u16,
    y: u16,
    device_settings: &mut settings::Settings,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    nav: &mut Nav,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    tf_tiers: [bool; 3],
) -> Screen {
    // 上一轮反馈横幅先清：本次点按若再不可用会重新设，
    // 其它动作则恢复完整设置页（含被横幅盖住的末行）。
    ui_state.settings_notice = None;
    // 底部三键：深色模式切换 / 充满重置电量 / 返回书架（Nav 的 Settings
    // Back 回到打开设置处，即书架）。
    if ui::settings_bottom_rect(0).contains(x, y) {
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
        return Screen::Settings;
    }
    if ui::settings_bottom_rect(1).contains(x, y) {
        // 电量估计校准：用户确认已充满，累计清零并立即
        // 落盘，横幅反馈新估计值（顶栏同步显示「估」）。
        device_settings.battery.reset_full();
        match settings::save_battery(&device_settings.battery) {
            Ok(()) => log::info!("settings: battery estimate reset to full (calibrated)"),
            Err(e) => log::error!("settings: save battery estimate failed: {e:?}"),
        }
        ui_state.settings_notice = Some(String::from("电量估计已重置为 100%（估算值）"));
        return Screen::Settings;
    }
    if ui::settings_bottom_rect(2).contains(x, y) {
        return Screen::from_nav(nav.handle(NavEvent::Back).screen);
    }
    match ui::settings_row_at(x, y) {
        Some(ui::SettingsRow::Pin) => {
            ui_state.pin_setup_error = None;
            if device_settings
                .pin_hash
                .and_then(PinCredential::unpack)
                .is_some()
            {
                Screen::PinManage
            } else {
                ui_state.pin_setup = Some(PinSetup::set_new());
                Screen::PinSetup
            }
        }
        Some(ui::SettingsRow::WakeTarget) => {
            device_settings.wake_target = match device_settings.wake_target {
                settings::WakeTarget::ReadingPage => settings::WakeTarget::LockScreen,
                settings::WakeTarget::LockScreen => settings::WakeTarget::ReadingPage,
            };
            device_settings.packed.wake_target = device_settings.wake_target.to_core();
            if let Err(e) = settings::save_wake_target(device_settings.wake_target) {
                log::error!("settings: save wake target failed: {e:?}");
            }
            if let Err(e) = settings::save_packed(&device_settings.packed) {
                log::error!("settings: save packed after wake target failed: {e:?}");
            }
            log::info!(
                "settings: deep sleep wake target -> {:?}",
                device_settings.wake_target
            );
            Screen::Settings
        }
        Some(ui::SettingsRow::FontSize) => {
            // 三段按钮直选档位；点标题区（段外）循环下一档。
            let current = device_settings.packed.font_size;
            let next = ui::font_size_at(x, y).unwrap_or_else(|| current.next());
            if next != current {
                device_settings.packed.font_size = next;
                match settings::save_packed(&device_settings.packed) {
                    Ok(()) => log::info!(
                        "settings: font size {}px -> {}px (degraded={})",
                        current.px(),
                        next.px(),
                        next.is_degraded(tf_tiers[next.index()])
                    ),
                    Err(e) => log::error!("settings: save font size failed: {e:?}"),
                }
                // 已打开的书立即按新档位（或降级 16px）重排
                // 分页并保留阅读位置，不用重开书。
                if let Some(session) = reading.as_mut() {
                    let (layout, _) =
                        reader_core::reading_layout_for_tier(next, tf_tiers[next.index()]);
                    session.relayout(layout);
                    log::info!(
                        "reading: relayout font={}px page={}/{}",
                        layout.font_px,
                        session.page_index() + 1,
                        session.page_count()
                    );
                }
            }
            Screen::Settings
        }
        Some(ui::SettingsRow::ScreenTimeout) => {
            // 整行点按循环档位 1/3/5/10 分钟/关并落盘；
            // 本次点按已重置熄屏计时（主循环 note_activity），
            // 新档位从现在起算，不会改完立刻渐暗。
            let current = device_settings.packed.screen_timeout;
            let next = current.next();
            device_settings.packed.screen_timeout = next;
            match settings::save_packed(&device_settings.packed) {
                Ok(()) => log::info!("settings: screen timeout {current:?} -> {next:?}"),
                Err(e) => log::error!("settings: save screen timeout failed: {e:?}"),
            }
            Screen::Settings
        }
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
                ui_state.settings_notice = Some(String::from("Wi-Fi 不可用，无法打开 Wi-Fi 设置"));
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
                log::warn!("settings: server keyboard unavailable (wifi service down)");
                ui_state.settings_notice =
                    Some(String::from("Wi-Fi 服务不可用，无法设置服务器地址"));
                Screen::Settings
            }
        }
        Some(ui::SettingsRow::Sync) => {
            log::info!(
                "settings: open sync screen (state={}, no auto network)",
                sync_service.state().message()
            );
            sync_service.clear_notice();
            Screen::Sync
        }
        Some(ui::SettingsRow::PerfOverlay) => {
            device_settings.packed.perf_overlay = !device_settings.packed.perf_overlay;
            match settings::save_packed(&device_settings.packed) {
                Ok(()) => log::info!(
                    "settings: perf overlay {}",
                    if device_settings.packed.perf_overlay {
                        "on"
                    } else {
                        "off"
                    }
                ),
                Err(e) => log::error!("settings: save perf overlay failed: {e:?}"),
            }
            Screen::Settings
        }
        // 行外区域不返回：出口是底部「返回书架」大按钮，
        // 防误触把人踢出设置页。
        None => Screen::Settings,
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
            None => {
                log::warn!("sync: server keyboard unavailable (wifi service down)");
                sync_service.set_notice("Wi-Fi 服务不可用，无法设置服务器地址");
                Screen::Sync
            }
        },
        ui::SyncTap::UsbUpload => Screen::UsbUpload,
        ui::SyncTap::Back => Screen::Settings,
    }
}

/// 书架/搜索/更新屏的 UI 状态（分页、提示、拼音输入）。
struct UiState {
    /// 锁屏 PIN 门（开机按 NVS 凭证+冷却状态恢复；
    /// 无 PIN 时 disabled，锁屏不会出现）。
    pin_gate: PinGate,
    /// 锁屏状态行（密码错误/确认键提示），冷却倒计时不存
    /// 这里、渲染时按剩余时间现算。
    lock_error: Option<String>,
    /// PIN 设置/更改/关闭流程（设置子屏期间有值）。
    pin_setup: Option<PinSetup>,
    pin_setup_error: Option<String>,
    shelf_page: usize,
    /// 书架分区（默认本地书：进书架扫 TF 卡直接展示）。
    shelf_tab: ui::ShelfTab,
    /// 设置页点按反馈横幅（Wi-Fi/服务器不可用等）：
    /// 下一次设置点按先清掉再执行，不长期挡行。
    settings_notice: Option<String>,
    shelf_notice: Option<String>,
    results_page: usize,
    results_notice: Option<String>,
    /// 已上屏关键词（明文，64 字上限与 sync-client 一致）。
    search_input: TextInput,
    /// 拼音输入法：字母进缓冲，候选点选上屏。
    ime: PinyinIme,
    search_notice: Option<String>,
    /// 目录屏状态（进目录时按当前书重建，离开不保留）。
    directory: Option<DirectoryState>,
    /// 按下高亮点（Down 置、Tap/Up 清）。
    pressed: Option<(u16, u16)>,
    /// 长按删书待确认的书（book_id, 书名）。
    pending_delete: Option<(String, String)>,
    /// USB 传书屏状态文案（等待/进度/结果）。
    upload_status: String,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            pin_gate: PinGate::disabled(),
            lock_error: None,
            pin_setup: None,
            pin_setup_error: None,
            shelf_page: 0,
            shelf_tab: ui::ShelfTab::Local,
            settings_notice: None,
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
            directory: None,
            pressed: None,
            pending_delete: None,
            upload_status: String::from("点「开始接收」后在电脑运行脚本"),
        }
    }
}

/// 目录屏状态：列表/跳章两态、列表分页、本页行标题缓存、
/// 跳章数字输入（reader-core NumInput，范围=本地章数）。
struct DirectoryState {
    origin: DirectoryOrigin,
    mode: ui::DirectoryMode,
    page: usize,
    rows: Vec<ui::DirectoryRow>,
    input: NumInput,
    notice: Option<String>,
}

fn page_count(total: usize) -> usize {
    total.div_ceil(ui::LIBRARY_PAGE_ROWS).max(1)
}

fn visible_on_page(total: usize, page: usize) -> usize {
    total
        .saturating_sub(page * ui::LIBRARY_PAGE_ROWS)
        .min(ui::LIBRARY_PAGE_ROWS)
}

/// 当前书架分区的书在全书架中的下标（本地/在线分区过滤，
/// 点行/长按/翻页都按这份下标换算，不打开错书）。
fn shelf_visible_indices(sync_service: &sync::SyncService, tab: ui::ShelfTab) -> Vec<usize> {
    sync_service
        .shelf_books()
        .iter()
        .enumerate()
        .filter(|(_, b)| tab.matches(b.is_local_import()))
        .map(|(i, _)| i)
        .collect()
}

/// 书架屏点按：本地/在线分区 + 本分区必要按钮 + 点书打开
/// 本地章节阅读 + 列表翻页。
/// 「更新」先进更新屏选下载方式（进屏不联网）：同步
/// 更新每本最多 100 章，或强制下载全部；点下载键才
/// 自动连已存 Wi-Fi 阻塞下载（handle_update_tap）。
// 参数即 main 持有的服务集合（同步/UI 状态/阅读会话/
// 字号），打包成结构体只为过 lint 不划算。
/// 二次确认屏点按：确认才执行危险操作，取消回原屏。
#[allow(clippy::too_many_arguments)]
fn handle_confirm_tap(
    x: u16,
    y: u16,
    action: ConfirmAction,
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    backlight_off: &mut dyn FnMut(),
    cancel_poll: &mut dyn FnMut() -> bool,
) -> Screen {
    let back = Screen::Confirm { action }
        .back_target()
        .unwrap_or(Screen::Home);
    if ui::confirm_button_at(x, y) != Some(0) {
        ui_state.pending_delete = None;
        return back;
    }
    match action {
        ConfirmAction::ForceAll => run_update_blocking(
            display,
            wifi_service,
            sync_service,
            ui_state,
            true,
            None,
            cancel_poll,
        ),
        ConfirmAction::PowerOff => {
            save_reading_bookmark(reading.as_ref());
            backlight_off();
            if let Some(d) = display.as_mut() {
                let _ = d.set_sleep(true);
            }
            log::info!("power off confirmed");
            #[cfg(not(feature = "qemu"))]
            power::enter_power_off();
            #[cfg(feature = "qemu")]
            Screen::Home
        }
        ConfirmAction::DeleteBook => {
            if let Some((book_id, title)) = ui_state.pending_delete.take() {
                if sync_service.delete_book(&book_id) {
                    if reading.as_ref().is_some_and(|r| r.book_id() == book_id) {
                        *reading = None;
                    }
                    ui_state.shelf_notice = Some(format!("已删除《{title}》"));
                }
            }
            Screen::Shelf
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_shelf_tap(
    x: u16,
    y: u16,
    _display: &mut Option<display::Display>,
    _wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    layout: reader_core::LayoutConfig,
    nav: &mut Nav,
) -> Screen {
    let indices = shelf_visible_indices(sync_service, ui_state.shelf_tab);
    let total = indices.len();
    let visible = visible_on_page(total, ui_state.shelf_page);
    match ui::shelf_tap_at(ui_state.shelf_tab, x, y, visible) {
        Some(ui::ShelfTap::Tab(tab)) => {
            ui_state.shelf_tab = tab;
            ui_state.shelf_page = 0;
            ui_state.shelf_notice = None;
            if tab == ui::ShelfTab::Local {
                // 切回本地页顺手重扫：新拷的 txt 直接出现。
                sync_service.scan_and_import_local_books();
            }
            Screen::Shelf
        }
        Some(ui::ShelfTap::Rescan) => {
            if !sync_service.sd_mounted() {
                ui_state.shelf_notice = Some(String::from("没检测到 TF 卡，插卡后再扫描"));
            } else {
                let before = shelf_visible_indices(sync_service, ui::ShelfTab::Local).len();
                sync_service.scan_and_import_local_books();
                let after = shelf_visible_indices(sync_service, ui::ShelfTab::Local).len();
                ui_state.shelf_notice = Some(if after > before {
                    format!("扫描完成，新导入 {} 本本地书", after - before)
                } else {
                    format!("扫描完成，TF 卡本地书共 {after} 本")
                });
            }
            Screen::Shelf
        }
        Some(ui::ShelfTap::Search) => {
            ui_state.search_notice = None;
            Screen::Search
        }
        Some(ui::ShelfTap::SyncUpdate) => {
            let detail = sync_service.update_choice_detail();
            sync_service.set_update_message("更新章节", &detail, false);
            Screen::Update
        }
        Some(ui::ShelfTap::Settings) => {
            nav.handle(NavEvent::OpenSettings);
            Screen::Settings
        }
        Some(ui::ShelfTap::Row(row)) => {
            let Some(&index) = indices.get(ui_state.shelf_page * ui::LIBRARY_PAGE_ROWS + row)
            else {
                return Screen::Shelf;
            };
            let dest = open_book(index, sync_service, ui_state, reading, layout);
            if dest == Screen::Reading {
                nav.handle(NavEvent::OpenBook);
            }
            dest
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

/// 进目录屏：按当前打开的书重建状态（本地/远端章数以
/// 书架为准刷新、列表定位到当前章所在页、跳章输入范围
/// =本地章数、缓冲清空）。无打开的书返回书架（调用方
/// 已拦，这里兜底不进空目录）。
fn open_directory(
    origin: DirectoryOrigin,
    sync_service: &sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
) -> Screen {
    let Some(session) = reading.as_mut() else {
        return Screen::Shelf;
    };
    if let Some(book) = sync_service
        .shelf_books()
        .iter()
        .find(|b| b.book_id == session.book_id())
    {
        session.set_local_chapters(book.local_latest_chapter);
        session.set_remote_chapters(book.remote_latest_chapter);
    }
    let page = (session.chapter_index() as usize) / ui::DIRECTORY_PAGE_ROWS;
    log::info!(
        "directory: open origin={origin:?} book={} chapter={}/{} page={}",
        session.book_id(),
        session.chapter_index() + 1,
        session.local_chapters(),
        page + 1
    );
    ui_state.directory = Some(DirectoryState {
        origin,
        mode: ui::DirectoryMode::List,
        page,
        rows: Vec::new(),
        input: NumInput::for_chapters(session.local_chapters()),
        notice: None,
    });
    refresh_directory_rows(sync_service, ui_state, reading.as_ref());
    Screen::Directory
}

/// 重读本页章节行标题（读本地章节文件首行；只在进目录/
/// 翻页时调用并缓存，周期重绘不重读文件）。标题自带
/// 「第N章」不重复加章号，没有才补；文件缺失明示不画空行。
fn refresh_directory_rows(
    sync_service: &sync::SyncService,
    ui_state: &mut UiState,
    reading: Option<&ReadingSession>,
) {
    let (Some(directory), Some(session)) = (ui_state.directory.as_mut(), reading) else {
        return;
    };
    let start = directory.page * ui::DIRECTORY_PAGE_ROWS;
    let end = (start + ui::DIRECTORY_PAGE_ROWS).min(session.local_chapters() as usize);
    directory.rows = (start..end)
        .map(|index| {
            let chapter_index = index as u32;
            let title = match sync_service.load_local_chapter(session.book_id(), chapter_index) {
                Ok(text) => {
                    let (title, _) = reader_core::split_chapter_text(&text);
                    if title.is_empty() {
                        format!("第{}章（无标题）", chapter_index + 1)
                    } else if title.starts_with('第') && title.contains('章') {
                        title
                    } else {
                        format!("第{}章 {}", chapter_index + 1, title)
                    }
                }
                Err(_) => format!("第{}章（本地文件缺失）", chapter_index + 1),
            };
            ui::DirectoryRow {
                chapter_index,
                title,
            }
        })
        .collect();
}

/// 目录屏点按：列表态点行跳章/翻页/进跳章态/返回；
/// 跳章态数字键盘喂 NumInput（越界/空/0 拒绝并上屏
/// 原因、缓冲保留退格修改；取消回列表态）。跳章成功
/// 加载目标章正文进阅读页，加载失败留在目录明示原因、
/// 阅读位置不动；跳当前章等于返回阅读保留当前页。
fn handle_directory_tap(
    x: u16,
    y: u16,
    sync_service: &sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    nav: &mut Nav,
) -> Screen {
    let Some(directory) = ui_state.directory.as_ref() else {
        return Screen::Shelf;
    };
    let origin = directory.origin;
    match directory.mode {
        ui::DirectoryMode::List => {
            let visible = directory.rows.len();
            match ui::directory_list_tap_at(x, y, visible) {
                Some(ui::DirectoryListTap::JumpInput) => {
                    if let Some(directory) = ui_state.directory.as_mut() {
                        directory.mode = ui::DirectoryMode::Jump;
                        directory.notice = None;
                        directory.input.clear();
                    }
                    Screen::Directory
                }
                Some(ui::DirectoryListTap::BackToReading) => {
                    exit_directory_to_reading(origin, ui_state, nav, false)
                }
                Some(ui::DirectoryListTap::BackToShelf) => {
                    exit_directory_to_shelf(origin, ui_state, nav)
                }
                Some(ui::DirectoryListTap::Row(row)) => {
                    let chapter_index = ui_state
                        .directory
                        .as_ref()
                        .and_then(|d| d.rows.get(row))
                        .map(|r| r.chapter_index);
                    match chapter_index {
                        Some(chapter_index) => jump_to_chapter(
                            chapter_index,
                            origin,
                            sync_service,
                            ui_state,
                            reading,
                            nav,
                        ),
                        None => Screen::Directory,
                    }
                }
                Some(ui::DirectoryListTap::PrevPage) => {
                    if let Some(directory) = ui_state.directory.as_mut() {
                        directory.page = directory.page.saturating_sub(1);
                        directory.notice = None;
                    }
                    refresh_directory_rows(sync_service, ui_state, reading.as_ref());
                    Screen::Directory
                }
                Some(ui::DirectoryListTap::NextPage) => {
                    let local = reading.as_ref().map_or(0, |s| s.local_chapters() as usize);
                    let pages = local.div_ceil(ui::DIRECTORY_PAGE_ROWS).max(1);
                    if let Some(directory) = ui_state.directory.as_mut() {
                        directory.page = (directory.page + 1).min(pages - 1);
                        directory.notice = None;
                    }
                    refresh_directory_rows(sync_service, ui_state, reading.as_ref());
                    Screen::Directory
                }
                None => Screen::Directory,
            }
        }
        ui::DirectoryMode::Jump => {
            let Some(key) = ui::directory_jump_key_at(x, y) else {
                return Screen::Directory;
            };
            let Some(directory) = ui_state.directory.as_mut() else {
                return Screen::Shelf;
            };
            match directory.input.press(key) {
                NumInputOutcome::Editing => {
                    directory.notice = None;
                    Screen::Directory
                }
                NumInputOutcome::Ignored => Screen::Directory,
                NumInputOutcome::Cancelled => {
                    directory.mode = ui::DirectoryMode::List;
                    directory.notice = None;
                    Screen::Directory
                }
                NumInputOutcome::Invalid(reason) => {
                    let local = reading.as_ref().map_or(0, |s| s.local_chapters());
                    directory.notice = Some(match reason {
                        InvalidReason::Empty => String::from("请输入章节号再确认"),
                        InvalidReason::Zero => String::from("章节号从 1 开始，退格修改"),
                        InvalidReason::OutOfRange { value, total } => {
                            format!("第{value}章超出本地范围（本地共{total}章），退格修改")
                        }
                    });
                    log::info!("directory: jump rejected reason={reason:?} local={local}");
                    Screen::Directory
                }
                NumInputOutcome::JumpToChapter(chapter) => {
                    jump_to_chapter(chapter - 1, origin, sync_service, ui_state, reading, nav)
                }
            }
        }
    }
}

/// 跳到目标章（0 起下标）：同章直接回阅读保留页；
/// 异章加载本地正文后 load_chapter 从第一页读。
/// 加载失败留在目录、notice 明示，位置不动。
fn jump_to_chapter(
    chapter_index: u32,
    origin: DirectoryOrigin,
    sync_service: &sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    nav: &mut Nav,
) -> Screen {
    let Some(session) = reading.as_mut() else {
        return exit_directory_to_shelf(origin, ui_state, nav);
    };
    if chapter_index == session.chapter_index() {
        log::info!(
            "directory: jump to current chapter {} (keep page)",
            chapter_index + 1
        );
        return exit_directory_to_reading(origin, ui_state, nav, true);
    }
    match sync_service.load_local_chapter(session.book_id(), chapter_index) {
        Ok(text) => {
            session.load_chapter(chapter_index, &text, Resume::Start);
            log::info!(
                "directory: jumped book={} chapter={}/{} title={}",
                session.book_id(),
                session.chapter_index() + 1,
                session.local_chapters(),
                session.chapter_title()
            );
            exit_directory_to_reading(origin, ui_state, nav, true)
        }
        Err(message) => {
            log::warn!(
                "directory: jump to chapter {} failed: {message}",
                chapter_index + 1
            );
            if let Some(directory) = ui_state.directory.as_mut() {
                directory.notice = Some(message);
            }
            Screen::Directory
        }
    }
}

/// 离开目录回阅读页并同步 Nav：阅读入口走 TocJump
/// （跳章）/Back（不跳章），书架入口走 OpenBook。
fn exit_directory_to_reading(
    origin: DirectoryOrigin,
    ui_state: &mut UiState,
    nav: &mut Nav,
    jumped: bool,
) -> Screen {
    ui_state.directory = None;
    match origin {
        DirectoryOrigin::Reading => {
            nav.handle(if jumped {
                NavEvent::TocJump
            } else {
                NavEvent::Back
            });
        }
        DirectoryOrigin::Shelf => {
            nav.handle(NavEvent::OpenBook);
        }
    }
    Screen::Reading
}

/// 离开目录回书架并同步 Nav：阅读入口 Toc→Reading→Shelf
/// 两级 Back，书架入口 Nav 本就在 Shelf。
fn exit_directory_to_shelf(
    origin: DirectoryOrigin,
    ui_state: &mut UiState,
    nav: &mut Nav,
) -> Screen {
    ui_state.directory = None;
    if origin == DirectoryOrigin::Reading {
        nav.handle(NavEvent::Back);
        nav.handle(NavEvent::Back);
    }
    Screen::Shelf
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
    layout: reader_core::LayoutConfig,
) -> Screen {
    let Some(book) = sync_service.shelf_books().get(index).cloned() else {
        return Screen::Shelf;
    };
    if reading
        .as_ref()
        .is_some_and(|r| r.book_id() == book.book_id)
    {
        // 书架可能刚同步更新过本地/远端章数，刷新后再回阅读页。
        if let Some(session) = reading.as_mut() {
            session.set_local_chapters(book.local_latest_chapter);
            session.set_remote_chapters(book.remote_latest_chapter);
        }
        ui_state.shelf_notice = None;
        return Screen::Reading;
    }
    if book.local_latest_chapter == 0 {
        ui_state.shelf_notice = Some(format!(
            "《{}》本地无章节，先同步更新",
            book.display_title()
        ));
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
                book.display_title(),
                book.local_latest_chapter
            );
            let mut session = ReadingSession::open(
                index,
                book.book_id.clone(),
                book.display_title(),
                book.local_latest_chapter,
                0,
                &text,
                layout,
                Resume::Start,
            );
            session.set_remote_chapters(book.remote_latest_chapter);
            *reading = Some(session);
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
/// 任一不成立返回 None（无会话），绝不打开错书。
fn restore_reading(
    bookmark: reader_core::ShelfBookmark,
    sync_service: &sync::SyncService,
    layout: reader_core::LayoutConfig,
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
            let mut session = ReadingSession::open(
                bookmark.shelf_index,
                book.book_id.clone(),
                book.display_title(),
                book.local_latest_chapter,
                bookmark.chapter_index,
                &text,
                layout,
                Resume::CharOffset(bookmark.char_offset),
            );
            session.set_remote_chapters(book.remote_latest_chapter);
            Some(session)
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
    // 同步更新可能刚下载了新章节，本地/远端章数以书架为准。
    if let Some(book) = sync_service
        .shelf_books()
        .iter()
        .find(|b| b.book_id == session.book_id())
    {
        session.set_local_chapters(book.local_latest_chapter);
        session.set_remote_chapters(book.remote_latest_chapter);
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

/// 更新屏点按：同步更新（每本最多 100 章；上一轮失败
/// 时为重试续跑、原口径不变）/ 强制下载全部（书架
/// 全部书不受上限）/ 返回书架。进屏不联网，点下载
/// 键才走 run_update_blocking 自动连 Wi-Fi。
fn handle_update_tap(
    x: u16,
    y: u16,
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    cancel_poll: &mut dyn FnMut() -> bool,
) -> Screen {
    match ui::update_tap_at(x, y) {
        Some(ui::UpdateTap::SyncUpdate) => {
            if sync_service.update_failed() {
                let (force_all, only_book_id) = sync_service.update_retry_params();
                run_update_blocking(
                    display,
                    wifi_service,
                    sync_service,
                    ui_state,
                    force_all,
                    only_book_id.as_deref(),
                    cancel_poll,
                )
            } else {
                run_update_blocking(
                    display,
                    wifi_service,
                    sync_service,
                    ui_state,
                    false,
                    None,
                    cancel_poll,
                )
            }
        }
        Some(ui::UpdateTap::ForceAll) => Screen::Confirm {
            action: ConfirmAction::ForceAll,
        },
        Some(ui::UpdateTap::Back) => Screen::Shelf,
        None => Screen::Update,
    }
}

/// 读完下载提醒屏点按：再下100章/强制下载全部只针对
/// 当前书走同步更新流程（自动连 Wi-Fi 等与更新屏
/// 同一路径，下载完停更新屏看汇总）；返回书架/继续
/// 停留不联网。提醒产生本身从不联网，必须点选。
#[allow(clippy::too_many_arguments)]
fn handle_download_prompt_tap(
    x: u16,
    y: u16,
    display: &mut Option<display::Display>,
    wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    reading: &mut Option<ReadingSession>,
    nav: &mut Nav,
    cancel_poll: &mut dyn FnMut() -> bool,
) -> Screen {
    let Some(choice) = ui::download_prompt_choice_at(x, y) else {
        return Screen::DownloadPrompt;
    };
    let Some(session) = reading.as_mut() else {
        return Screen::Shelf;
    };
    let book_id = session.book_id().to_string();
    let force_all = session.resolve_download_prompt(choice);
    log::info!("reading: download prompt choice={choice:?} book={book_id} force_all={force_all:?}");
    match choice {
        reader_core::DownloadChoice::Next100 | reader_core::DownloadChoice::ForceAll => {
            // 更新屏是书架子屏：Nav 先 Reading→Shelf，
            // 下载完返回书架、点「阅读」回阅读页。
            nav.handle(NavEvent::Back);
            run_update_blocking(
                display,
                wifi_service,
                sync_service,
                ui_state,
                force_all.unwrap_or(false),
                Some(&book_id),
                cancel_poll,
            )
        }
        reader_core::DownloadChoice::BackToShelf => {
            nav.handle(NavEvent::Back);
            Screen::Shelf
        }
        reader_core::DownloadChoice::Stay => Screen::Reading,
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
        // 无同步服务器地址 = 板载直连模式（搜索直连上游），
        // 不再拦截；一键更新仍需服务器，run_update 内明示。
        let _ = sync_service;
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
/// `force_all` 强制下载全部不受每本 100 章上限；
/// `only_book_id` 只更新一本（读完提醒屏），None 为
/// 书架全部书（更新屏两键）。
fn run_update_blocking(
    display: &mut Option<display::Display>,
    mut wifi_service: Option<&mut wifi::WifiService>,
    sync_service: &mut sync::SyncService,
    ui_state: &mut UiState,
    force_all: bool,
    only_book_id: Option<&str>,
    cancel_poll: &mut dyn FnMut() -> bool,
) -> Screen {
    if sync_service.shelf_books().is_empty() {
        ui_state.shelf_notice = Some(String::from("书架是空的，先搜索加入书籍"));
        return Screen::Shelf;
    }
    let auto_connected = match ensure_wifi(display, wifi_service.as_deref_mut(), sync_service) {
        Ok(auto) => auto,
        Err(message) => {
            // 还没跑起来就失败：记下本轮参数，「重试
            // 更新」按原范围/强制口径重走。
            sync_service.note_update_attempt(force_all, only_book_id);
            sync_service.set_update_message("更新失败", &message, true);
            return Screen::Update;
        }
    };
    {
        let mut progress = |headline: &str, detail: &str| {
            if let Some(d) = display.as_mut() {
                d.render_update(headline, detail, false, true);
                let _ = d.flush_full_frame();
            }
            // 取消键：点中返回 false，同步层停下并批末写索引。
            !cancel_poll()
        };
        sync_service.run_update(&mut progress, force_all, only_book_id);
    }
    disconnect_if_auto(wifi_service, auto_connected);
    Screen::Update
}

/// 搜索前置条件横幅：无 Wi-Fi/未连/无服务器地址时引导，
/// 不让用户输完才发现搜不了。
fn search_precondition(
    wifi_service: Option<&wifi::WifiService>,
    sync_service: &sync::SyncService,
) -> Option<&'static str> {
    match wifi_service {
        None => Some("Wi-Fi 不可用：先到设置检查"),
        Some(service) if service.flow().connected_ssid().is_none() => {
            Some("未连 Wi-Fi：搜索时自动连已存网络，或先到设置连接")
        }
        Some(service) if service.server_address().is_none() => {
            Some("板载直连模式：搜索直连番茄，无需同步服务器")
        }
        _ => {
            let _ = sync_service;
            None
        }
    }
}
