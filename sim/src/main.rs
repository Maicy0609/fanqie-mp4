//! fanqie-sim — desktop simulator for the fanqie-mp4 reader.
//!
//! Renders 320x480 screens exactly as the firmware framebuffer would
//! hold them: the reading page (default), the catalog chapter-jump
//! screen with its numeric keypad (`--screen catalog`), the lock
//! screen (`--screen lock`, PIN keypad; `--locked-cooldown` renders
//! the greyed-out cooldown state) and the home app grid
//! (`--screen home`). Two modes:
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
    Catalog,
    Lock,
    Home,
}

struct Args {
    png_path: Option<PathBuf>,
    screen: Screen,
    page: usize, // 1-based, as typed by the user
    font_path: Option<PathBuf>,
    font_index: Option<u32>,
    window: bool,
    locked_cooldown: bool,
}

fn parse_args() -> Result<Args, String> {
    let mut args = Args {
        png_path: None,
        screen: Screen::Reading,
        page: 1,
        font_path: None,
        font_index: None,
        window: false,
        locked_cooldown: false,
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
                    .ok_or("--screen needs reading|catalog|lock|home")?;
                args.screen = match v.as_str() {
                    "reading" => Screen::Reading,
                    "catalog" | "jump" => Screen::Catalog,
                    "lock" => Screen::Lock,
                    "home" => Screen::Home,
                    other => {
                        return Err(format!(
                            "invalid --screen value: {other} (reading|catalog|lock|home)"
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
            "--window" => args.window = true,
            // Placeholder cooldown state for --screen lock: greyed
            // keypad + remaining-time countdown (docs/ui.md 锁屏冷却).
            "--locked-cooldown" => args.locked_cooldown = true,
            "-h" | "--help" => {
                println!(
                    "fanqie-sim — 320x480 reader simulator\n\n\
                     USAGE:\n  fanqie-sim [--screen reading|catalog|lock|home] [--png <path>] [--page <n>]\n  \
                     fanqie-sim [--font <path>] [--font-index <n>] [--locked-cooldown]\n  \
                     fanqie-sim --window   (requires building with --features window)\n\n\
                     Default: render reading page 1 to ./sim-page.png (offscreen,\n\
                     headless-safe). --screen catalog renders the chapter-jump\n\
                     numeric-keypad screen to ./sim-catalog.png; --screen lock the\n\
                     PIN lock screen to ./sim-lock.png (add --locked-cooldown for\n\
                     the greyed keypad + countdown state, ./sim-lock-cooldown.png);\n\
                     --screen home the app grid to ./sim-home.png."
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

    let renderer = TextRenderer::load(args.font_path.as_deref(), args.font_index);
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
            Screen::Catalog => "sim-catalog.png",
            Screen::Lock if args.locked_cooldown => "sim-lock-cooldown.png",
            Screen::Lock => "sim-lock.png",
            Screen::Home => "sim-home.png",
        })
    });
    let mut fb = Framebuffer::new(fb::PAPER);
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
            "catalog jump screen (numeric keypad)".to_string()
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
    };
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
