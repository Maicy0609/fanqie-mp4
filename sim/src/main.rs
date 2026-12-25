//! fanqie-sim — desktop simulator for the fanqie-mp4 reader.
//!
//! Renders 320x480 screens exactly as the firmware framebuffer would
//! hold them: the reading page (default), the catalog chapter-jump
//! screen (`--screen catalog-list` list state, `--screen catalog`
//! jump state with standard phone keypad), the lock
//! screen (`--screen lock`, PIN keypad; `--locked-cooldown` renders
//! the greyed-out cooldown state), the home app grid
//! (`--screen home`), the Wi-Fi list/status screens
//! (`--screen wifi [--wifi-state list|scanning|connecting|connected|failed]`)
//! and the English keyboard (`--screen keyboard`, page/shift/reveal
//! variants via `--keyboard-*`). Wi-Fi/keyboard state and geometry
//! come from reader-core, shared with the firmware. Two modes:
//!   * offscreen (default): render one page to a PNG file — works headless,
//!     used for CI/sandbox verification;
//!   * window (`--features window` + `--window`): interactive minifb window,
//!     arrow keys / space / mouse click to turn pages.
//!
//! Pagination currently uses the placeholder layout in `layout.rs`;
//! TODO(reader-core integration): swap in crates/reader-core pagination,
//! chapter detection and bookmark state when that crate lands.

mod fb;
mod font;
mod layout;
mod png;
mod render;
mod sample;

use std::path::PathBuf;
use std::process::ExitCode;

use fb::Framebuffer;
use font::TextRenderer;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Screen {
    Reading,
    Shelf,
    Catalog,
    CatalogList,
    Lock,
    Home,
    Wifi,
    Keyboard,
    Sync,
}

/// 同步屏状态变体（离屏渲染对照用）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum SyncSampleState {
    Idle,
    Running,
    Done,
    Failed,
}

/// Wi-Fi 屏状态变体（离屏渲染对照用）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum WifiSampleState {
    List,
    Scanning,
    Connecting,
    Connected,
    Failed,
}

/// 键盘屏输入目标：Wi-Fi 密码 / 同步服务器地址
/// （同一键盘；token 已硬编码，无输入入口）。
#[derive(Clone, Copy, PartialEq, Eq)]
enum KeyboardTarget {
    Password,
    Server,
}

struct Args {
    png_path: Option<PathBuf>,
    screen: Screen,
    page: usize, // 1-based, as typed by the user
    font_path: Option<PathBuf>,
    font_index: Option<u32>,
    bitmap_font_dir: Option<PathBuf>,
    use_bitmap_font: bool,
    window: bool,
    locked_cooldown: bool,
    wifi_state: WifiSampleState,
    sync_state: SyncSampleState,
    keyboard_page: reader_core::keyboard::KeyboardPage,
    keyboard_shift: reader_core::keyboard::ShiftState,
    keyboard_reveal: bool,
    keyboard_target: KeyboardTarget,
    dark: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        png_path: None,
        screen: Screen::Reading,
        page: 1,
        font_path: None,
        font_index: None,
        bitmap_font_dir: None,
        use_bitmap_font: true,
        window: false,
        locked_cooldown: false,
        wifi_state: WifiSampleState::List,
        sync_state: SyncSampleState::Idle,
        keyboard_page: reader_core::keyboard::KeyboardPage::Letters,
        keyboard_shift: reader_core::keyboard::ShiftState::Off,
        keyboard_reveal: false,
        keyboard_target: KeyboardTarget::Password,
        dark: false,
    };
    let mut iter = std::env::args().skip(1);
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--png" => {
                args.png_path = Some(PathBuf::from(
                    iter.next().ok_or("--png needs a path argument")?,
                ));
            }
            "--screen" => {
                let v = iter
                    .next()
                    .ok_or("--screen needs reading|shelf|catalog|catalog-list|lock|home|wifi|keyboard|sync")?;
                args.screen = match v.as_str() {
                    "reading" => Screen::Reading,
                    "shelf" => Screen::Shelf,
                    "catalog" | "jump" => Screen::Catalog,
                    "catalog-list" => Screen::CatalogList,
                    "lock" => Screen::Lock,
                    "home" => Screen::Home,
                    "wifi" => Screen::Wifi,
                    "keyboard" => Screen::Keyboard,
                    "sync" => Screen::Sync,
                    other => {
                        return Err(format!(
                            "invalid --screen value: {other} \
                             (reading|shelf|catalog|catalog-list|lock|home|wifi|keyboard|sync)"
                        ))
                    }
                };
            }
            "--page" => {
                let v = iter.next().ok_or("--page needs a number")?;
                args.page = v
                    .parse()
                    .map_err(|_| format!("invalid --page value: {v}"))?;
                if args.page == 0 {
                    return Err("--page is 1-based, got 0".to_string());
                }
            }
            "--font" => {
                args.font_path = Some(PathBuf::from(
                    iter.next().ok_or("--font needs a path argument")?,
                ));
            }
            "--font-index" => {
                let v = iter.next().ok_or("--font-index needs a number")?;
                args.font_index = Some(
                    v.parse()
                        .map_err(|_| format!("invalid --font-index value: {v}"))?,
                );
            }
            "--bitmap-font-dir" => {
                args.bitmap_font_dir = Some(PathBuf::from(
                    iter.next()
                        .ok_or("--bitmap-font-dir needs a path argument")?,
                ));
            }
            "--no-bitmap-font" => args.use_bitmap_font = false,
            "--window" => args.window = true,
            "--dark" => args.dark = true,
            // Placeholder cooldown state for --screen lock: greyed
            // keypad + remaining-time countdown (docs/ui.md 锁屏冷却).
            "--locked-cooldown" => args.locked_cooldown = true,
            "--wifi-state" => {
                let v = iter
                    .next()
                    .ok_or("--wifi-state needs list|scanning|connecting|connected|failed")?;
                args.wifi_state = match v.as_str() {
                    "list" => WifiSampleState::List,
                    "scanning" => WifiSampleState::Scanning,
                    "connecting" => WifiSampleState::Connecting,
                    "connected" => WifiSampleState::Connected,
                    "failed" => WifiSampleState::Failed,
                    other => {
                        return Err(format!(
                            "invalid --wifi-state value: {other} \
                             (list|scanning|connecting|connected|failed)"
                        ))
                    }
                };
            }
            "--sync-state" => {
                let v = iter
                    .next()
                    .ok_or("--sync-state needs idle|running|done|failed")?;
                args.sync_state = match v.as_str() {
                    "idle" => SyncSampleState::Idle,
                    "running" => SyncSampleState::Running,
                    "done" => SyncSampleState::Done,
                    "failed" => SyncSampleState::Failed,
                    other => {
                        return Err(format!(
                            "invalid --sync-state value: {other} \
                             (idle|running|done|failed)"
                        ))
                    }
                };
            }
            "--keyboard-page" => {
                use reader_core::keyboard::KeyboardPage;
                let v = iter
                    .next()
                    .ok_or("--keyboard-page needs letters|symbols|more")?;
                args.keyboard_page = match v.as_str() {
                    "letters" => KeyboardPage::Letters,
                    "symbols" => KeyboardPage::Symbols,
                    "more" => KeyboardPage::MoreSymbols,
                    other => {
                        return Err(format!(
                            "invalid --keyboard-page value: {other} (letters|symbols|more)"
                        ))
                    }
                };
            }
            "--keyboard-shift" => {
                use reader_core::keyboard::ShiftState;
                let v = iter
                    .next()
                    .ok_or("--keyboard-shift needs off|once|locked")?;
                args.keyboard_shift = match v.as_str() {
                    "off" => ShiftState::Off,
                    "once" => ShiftState::Once,
                    "locked" => ShiftState::Locked,
                    other => {
                        return Err(format!(
                            "invalid --keyboard-shift value: {other} (off|once|locked)"
                        ))
                    }
                };
            }
            "--keyboard-reveal" => args.keyboard_reveal = true,
            "--keyboard-target" => {
                let v = iter
                    .next()
                    .ok_or("--keyboard-target needs password|server")?;
                args.keyboard_target = match v.as_str() {
                    "password" => KeyboardTarget::Password,
                    "server" => KeyboardTarget::Server,
                    other => {
                        return Err(format!(
                            "invalid --keyboard-target value: {other} (password|server)"
                        ))
                    }
                };
            }
            "-h" | "--help" => {
                println!(
                    "fanqie-sim — 320x480 reader simulator\n\n\
                     USAGE:\n  fanqie-sim [--screen reading|shelf|catalog|catalog-list|lock|home|wifi|keyboard|sync] [--png <path>] [--page <n>]\n  \
                     fanqie-sim [--font <path>] [--font-index <n>] [--locked-cooldown]\n  \
                     fanqie-sim [--wifi-state list|scanning|connecting|connected|failed]\n  \
                     fanqie-sim [--keyboard-page letters|symbols|more] [--keyboard-shift off|once|locked]\n  \
                     fanqie-sim [--keyboard-reveal] [--keyboard-target password|server]\n  \
                     fanqie-sim [--sync-state idle|running|done|failed]\n  \
                     fanqie-sim --window   (requires building with --features window)\n\n\
                     Default: render reading page 1 to ./sim-page.png (offscreen,\n\
                     headless-safe). --screen catalog-list renders the catalog\n\
                     list to ./sim-catalog-list.png, --screen catalog the jump\n\
                     keypad screen to ./sim-catalog.png; --screen lock the\n\
                     PIN lock screen to ./sim-lock.png (add --locked-cooldown for\n\
                     the greyed keypad + countdown state, ./sim-lock-cooldown.png);\n\
                     --screen home the app grid to ./sim-home.png; --screen wifi\n\
                     the Wi-Fi list to ./sim-wifi.png (--wifi-state picks the\n\
                     scanning/connecting/connected/failed variants); --screen\n\
                     keyboard the English keyboard to ./sim-keyboard.png\n\
                     (--keyboard-* picks page/shift/reveal/target variants); --screen\
                     sync the manual-sync screen to ./sim-sync.png (--sync-state picks\
                     the running/done/failed variants)."
                );
                std::process::exit(0);
            }
            other => return Err(format!("unknown argument: {other} (try --help)")),
        }
    }
    Ok(args)
}

fn main() -> ExitCode {
    let args = match parse_args() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error: {e}");
            return ExitCode::FAILURE;
        }
    };

    let renderer = TextRenderer::load(
        args.font_path.as_deref(),
        args.font_index,
        args.bitmap_font_dir.as_deref(),
        args.use_bitmap_font,
    );
    println!("{}", renderer.describe());

    let pages = layout::paginate(
        &renderer,
        sample::PARAGRAPHS,
        render::body_width(),
        render::BODY_PX,
        render::lines_per_page(),
    );
    println!(
        "placeholder pagination: {} page(s), {} lines/page (TODO: reader-core)",
        pages.len(),
        render::lines_per_page()
    );

    if args.window {
        return run_window(&renderer, &pages, args.page - 1);
    }

    let png_path = args.png_path.clone().unwrap_or_else(|| {
        PathBuf::from(match args.screen {
            Screen::Reading => "sim-page.png",
            Screen::Shelf => "sim-shelf.png",
            Screen::Catalog => "sim-catalog.png",
            Screen::CatalogList => "sim-catalog-list.png",
            Screen::Lock if args.locked_cooldown => "sim-lock-cooldown.png",
            Screen::Lock => "sim-lock.png",
            Screen::Home => "sim-home.png",
            Screen::Wifi => match args.wifi_state {
                WifiSampleState::List => "sim-wifi.png",
                WifiSampleState::Scanning => "sim-wifi-scanning.png",
                WifiSampleState::Connecting => "sim-wifi-connecting.png",
                WifiSampleState::Connected => "sim-wifi-connected.png",
                WifiSampleState::Failed => "sim-wifi-failed.png",
            },
            Screen::Sync => match args.sync_state {
                SyncSampleState::Idle => "sim-sync.png",
                SyncSampleState::Running => "sim-sync-running.png",
                SyncSampleState::Done => "sim-sync-done.png",
                SyncSampleState::Failed => "sim-sync-failed.png",
            },
            Screen::Keyboard => match (args.keyboard_target, args.keyboard_page) {
                (KeyboardTarget::Server, _) => "sim-keyboard-server.png",
                (_, reader_core::keyboard::KeyboardPage::Symbols) => "sim-keyboard-symbols.png",
                (_, reader_core::keyboard::KeyboardPage::MoreSymbols) => {
                    "sim-keyboard-more-symbols.png"
                }
                _ => "sim-keyboard.png",
            },
        })
    });
    let mut fb = Framebuffer::new(fb::PAPER);
    fb.set_dark_mode(args.dark);
    let what = match args.screen {
        Screen::Reading => {
            let page_idx = (args.page - 1).min(pages.len().saturating_sub(1));
            if page_idx != args.page - 1 {
                eprintln!(
                    "warning: --page {} out of range, rendering page {}",
                    args.page,
                    page_idx + 1
                );
            }
            render::render_page(
                &mut fb,
                &renderer,
                sample::BOOK_TITLE,
                sample::CHAPTER_TITLE,
                &pages[page_idx],
                page_idx,
                pages.len(),
            );
            format!("reading page {}/{}", page_idx + 1, pages.len())
        }
        Screen::Shelf => {
            render::render_shelf(&mut fb, &renderer, sample::SHELF_BOOKS);
            "bookshelf screen".to_string()
        }
        Screen::Catalog => {
            render::render_catalog_jump(
                &mut fb,
                &renderer,
                sample::BOOK_TITLE,
                sample::JUMP_INPUT,
                sample::TOTAL_CHAPTERS,
                sample::CATALOG_ROWS,
                sample::CURRENT_CHAPTER,
            );
            "catalog jump screen (standard phone keypad)".to_string()
        }
        Screen::CatalogList => {
            render::render_catalog_list(
                &mut fb,
                &renderer,
                sample::BOOK_TITLE,
                sample::TOTAL_CHAPTERS,
                sample::CATALOG_ROWS,
                sample::CURRENT_CHAPTER,
            );
            "catalog list screen".to_string()
        }
        Screen::Lock => {
            let cooldown = args.locked_cooldown.then_some(sample::LOCK_COOLDOWN_SECS);
            render::render_lock(&mut fb, &renderer, sample::LOCK_ENTERED, false, cooldown);
            if args.locked_cooldown {
                "lock screen (cooldown: greyed keypad + countdown)".to_string()
            } else {
                "lock screen (PIN keypad)".to_string()
            }
        }
        Screen::Home => {
            render::render_home(&mut fb, &renderer);
            "home screen (app grid)".to_string()
        }
        Screen::Wifi => {
            // 状态全部由 reader-core 状态机驱动（sample 构造），
            // sim 只按状态选列表屏/状态屏绘制。
            let flow = match args.wifi_state {
                WifiSampleState::List => sample::wifi_flow_list(),
                WifiSampleState::Scanning => sample::wifi_flow_scanning(),
                WifiSampleState::Connecting => sample::wifi_flow_connecting(),
                WifiSampleState::Connected => sample::wifi_flow_connected(),
                WifiSampleState::Failed => sample::wifi_flow_failed(),
            };
            match args.wifi_state {
                WifiSampleState::List | WifiSampleState::Scanning => {
                    render::render_wifi_list(&mut fb, &renderer, &flow);
                }
                _ => render::render_wifi_status(&mut fb, &renderer, &flow),
            }
            format!("wifi screen ({:?})", flow.state())
        }
        Screen::Sync => {
            let flow = match args.sync_state {
                SyncSampleState::Idle => sample::sync_flow_idle(),
                SyncSampleState::Running => sample::sync_flow_running(),
                SyncSampleState::Done => sample::sync_flow_done(),
                SyncSampleState::Failed => sample::sync_flow_failed(),
            };
            render::render_sync(&mut fb, &renderer, &flow);
            format!("sync screen ({})", flow.state().message())
        }
        Screen::Keyboard => {
            let (mut input, title, label, placeholder) = match args.keyboard_target {
                KeyboardTarget::Password => (
                    // 走 Wi-Fi 流程选网络后的键盘，与固件路径一致。
                    sample::wifi_flow_password()
                        .keyboard()
                        .expect("password flow has keyboard")
                        .clone(),
                    "Wi-Fi 密码",
                    "网络：Maicy-Home",
                    "输入密码",
                ),
                KeyboardTarget::Server => (
                    sample::keyboard_server_input(),
                    "同步服务器",
                    "服务器地址",
                    "如 http://192.168.1.10:18921",
                ),
            };
            sample::adjust_keyboard_sample(
                &mut input,
                args.keyboard_page,
                args.keyboard_shift,
                args.keyboard_reveal,
            );
            render::render_keyboard_screen(
                &mut fb,
                &renderer,
                title,
                label,
                placeholder,
                &input,
                None,
            );
            format!(
                "keyboard screen (page {:?}, shift {:?})",
                input.page(),
                input.shift()
            )
        }
    };
    if renderer.missing_count() > 0 {
        println!(
            "warning: {} missing glyph(s) drawn as □",
            renderer.missing_count()
        );
    }
    match png::save(&fb, &png_path) {
        Ok(()) => {
            println!(
                "rendered {what} -> {} ({}x{})",
                png_path.display(),
                fb::WIDTH,
                fb::HEIGHT
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("error: writing {}: {e}", png_path.display());
            ExitCode::FAILURE
        }
    }
}

#[cfg(feature = "window")]
fn run_window(renderer: &TextRenderer, pages: &[layout::Page], start_page: usize) -> ExitCode {
    use minifb::{Key, MouseButton, MouseMode, Scale, Window, WindowOptions};

    let mut window = match Window::new(
        "fanqie-sim — ←/→ or click to turn page, Esc to quit",
        fb::WIDTH,
        fb::HEIGHT,
        WindowOptions {
            scale: Scale::X2,
            ..WindowOptions::default()
        },
    ) {
        Ok(w) => w,
        Err(e) => {
            eprintln!("error: creating window: {e}");
            return ExitCode::FAILURE;
        }
    };
    window.set_target_fps(30);

    let mut page_idx = start_page.min(pages.len().saturating_sub(1));
    let mut fb = Framebuffer::new(fb::PAPER);
    let mut mouse_was_down = false;

    while window.is_open() && !window.is_key_down(Key::Escape) && !window.is_key_down(Key::Q) {
        // Keyboard page turns (edge-triggered).
        if window.is_key_pressed(Key::Right, minifb::KeyRepeat::No)
            || window.is_key_pressed(Key::Space, minifb::KeyRepeat::No)
            || window.is_key_pressed(Key::PageDown, minifb::KeyRepeat::No)
        {
            page_idx = (page_idx + 1).min(pages.len() - 1);
        }
        if window.is_key_pressed(Key::Left, minifb::KeyRepeat::No)
            || window.is_key_pressed(Key::PageUp, minifb::KeyRepeat::No)
        {
            page_idx = page_idx.saturating_sub(1);
        }
        // Mouse: page-turn hot zones (docs/ui.md) — left third of the
        // body = previous page, right third = next page, middle third
        // = menu (placeholder: no menu in the sim yet), chrome = nav.
        let mouse_down = window.get_mouse_down(MouseButton::Left);
        if mouse_down && !mouse_was_down {
            if let Some((mx, my)) = window.get_mouse_pos(MouseMode::Discard) {
                match render::tap_zone(mx as i32, my as i32) {
                    render::TapZone::NextPage => {
                        page_idx = (page_idx + 1).min(pages.len() - 1);
                    }
                    render::TapZone::PrevPage => {
                        page_idx = page_idx.saturating_sub(1);
                    }
                    render::TapZone::Menu | render::TapZone::Chrome => {}
                }
            }
        }
        mouse_was_down = mouse_down;

        render::render_page(
            &mut fb,
            renderer,
            sample::BOOK_TITLE,
            sample::CHAPTER_TITLE,
            &pages[page_idx],
            page_idx,
            pages.len(),
        );
        if let Err(e) = window.update_with_buffer(&fb.pixels, fb::WIDTH, fb::HEIGHT) {
            eprintln!("error: updating window: {e}");
            return ExitCode::FAILURE;
        }
    }
    ExitCode::SUCCESS
}

#[cfg(not(feature = "window"))]
fn run_window(_renderer: &TextRenderer, _pages: &[layout::Page], _start_page: usize) -> ExitCode {
    eprintln!(
        "error: this build has no window support; rebuild with \
         `cargo run --features window -- --window`, or use offscreen PNG mode"
    );
    ExitCode::FAILURE
}
