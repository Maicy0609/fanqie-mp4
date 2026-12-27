//! App registry, home-screen grid geometry, and the top-level
//! navigation state machine: lock screen → home → apps.
//!
//! Pure logic only — the firmware/sim layers draw screens and feed
//! touch events in. No external code was borrowed.
//!
//! ```text
//!            UnlockSucceeded        OpenApp(Ebook)
//!   Lock ───────────────────► Home ──────────────► Ebook(Shelf)
//!    ▲                         │ ▲                     │  │
//!    │ Lock (PIN set)          │ │ Back                │  ├─ OpenBook ─► Ebook(Reading)
//!    │ Home Back (optional)    │ │                     │  ├─ OpenSettings ─► Ebook(Settings)
//!    └─────────────────────────┘ │                     ▼  ▼
//!              OpenApp(placeholder)              Ebook(Toc)  (from Reading)
//!                                ▼
//!                        Placeholder(app) ──Back──► Home
//! ```
//!
//! Back is strictly hierarchical: Toc → Reading, Settings → wherever
//! it was opened from (Shelf or Reading), Reading → Shelf,
//! Shelf → Home, Placeholder → Home, Home → Lock only if
//! `home_back_locks` is set *and* a PIN exists, Lock → nowhere.
//! Invalid transitions are ignored ([`NavOutcome::changed`] =
//! `false`), never panics.
//!
//! # Relation to the other state machines
//!
//! - [`crate::pin::PinGate`] owns PIN entry; nav only hears
//!   [`NavEvent::UnlockSucceeded`] once the gate says
//!   [`crate::pin::PinOutcome::Unlock`]. With no PIN set (the
//!   default) [`Nav::boot`] starts at [`Screen::Home`] and the lock
//!   screen never appears.
//! - [`crate::state::ReadingState`] owns sleep timing inside the
//!   reader. On deep-sleep wake the firmware asks
//!   [`Nav::wake_from_deep_sleep`] which screen to show (per
//!   [`crate::settings::WakeTarget`]) instead of blindly refreshing
//!   the reading page; page-turn events must not reach the reading
//!   state machine while [`Screen::Lock`] is up.

use crate::num_input::Rect;
use crate::settings::WakeTarget;

/// Panel width in pixels (JC3248W535C, portrait).
pub const SCREEN_W_PX: u16 = 320;
/// Panel height in pixels.
pub const SCREEN_H_PX: u16 = 480;
/// Minimum home-grid cell edge (the default cell is 140px
/// ≈21.4mm on the 73.4mm-tall visible area; floor kept at 96).
pub const MIN_APP_CELL_PX: u16 = 96;
/// Default gap between home-grid cells.
pub const DEFAULT_GRID_GAP_PX: u16 = 12;
/// Home grid columns (2×2 for the current four apps).
pub const GRID_COLS: usize = 2;

/// Stable app identifiers. Numeric values are part of the registry
/// contract (logs, future persistence) — append, don't renumber.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AppId {
    /// 电子书 — the reader, the only real app today.
    Ebook = 0,
    /// 2048 — reserved slot, placeholder page for now.
    Game2048 = 1,
    /// Reserved mini-game slot, placeholder page for now.
    MiniGame = 2,
    /// Reserved utility slot, placeholder page for now.
    Utility = 3,
}

/// Icon placeholder identifiers. The firmware maps these to drawn
/// glyphs/bitmaps; core only names them so sim and firmware agree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IconId {
    Book,
    Tiles2048,
    Gamepad,
    Toolbox,
}

/// One home-screen app slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppEntry {
    pub id: AppId,
    /// Grid label.
    pub name: &'static str,
    pub icon: IconId,
    /// `true` → opening shows the 「敬请期待」 placeholder page
    /// ([`Screen::Placeholder`]) instead of a real app.
    pub placeholder: bool,
}

/// The app registry, in grid order (row-major): 电子书 first, then
/// three reserved slots for 2048 and future mini-apps. Placeholder
/// names are provisional labels for the slots; rename when the apps
/// land and flip `placeholder` to `false`.
pub const APPS: [AppEntry; 4] = [
    AppEntry {
        id: AppId::Ebook,
        name: "电子书",
        icon: IconId::Book,
        placeholder: false,
    },
    AppEntry {
        id: AppId::Game2048,
        name: "2048",
        icon: IconId::Tiles2048,
        placeholder: true,
    },
    AppEntry {
        id: AppId::MiniGame,
        name: "小游戏",
        icon: IconId::Gamepad,
        placeholder: true,
    },
    AppEntry {
        id: AppId::Utility,
        name: "小工具",
        icon: IconId::Toolbox,
        placeholder: true,
    },
];

/// Registry lookup by id.
pub fn app_entry(id: AppId) -> &'static AppEntry {
    APPS.iter()
        .find(|entry| entry.id == id)
        .expect("every AppId is registered in APPS")
}

/// One laid-out home-grid cell: which app, and where to draw /
/// hit-test it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppCell {
    pub app: AppId,
    pub rect: Rect,
}

/// The default home-grid area on the 320×480 panel: 292×292px at
/// (14, 96) — 14px side margins, title band above (y<96), hint
/// below (grid bottom 388). With the default 12px gap each cell is
/// 140×140 (≈21.4mm; 14+140+12+140+14=320) — above
/// [`MIN_APP_CELL_PX`].
pub fn home_grid_area() -> Rect {
    Rect::new(14, 96, 292, 292)
}

/// Lay out [`APPS`] as a 2-column grid inside `area` with `gap_px`
/// spacing, row-major. Remainder pixels go to the first rows/columns
/// so cells fill the area exactly, never overlap and never leave it
/// (same convention as [`crate::num_input::layout_keypad`]). Cell
/// size reaches [`MIN_APP_CELL_PX`] whenever the area allows it —
/// the default [`home_grid_area`] does.
pub fn layout_app_grid(area: Rect, gap_px: u16) -> [AppCell; APPS.len()] {
    let rows = APPS.len().div_ceil(GRID_COLS);
    let area_w = u32::from(area.w);
    let area_h = u32::from(area.h);
    // Clamp gaps so even a degenerate area keeps cells inside it.
    let gap_x = u32::from(gap_px).min(area_w / (GRID_COLS as u32 - 1).max(1));
    let gap_y = u32::from(gap_px).min(if rows > 1 {
        area_h / (rows as u32 - 1)
    } else {
        0
    });
    let cols = split_evenly(area_w - gap_x * (GRID_COLS as u32 - 1), GRID_COLS);
    let row_heights = split_evenly(area_h - gap_y * (rows as u32 - 1), rows);

    let mut cells = [AppCell {
        app: AppId::Ebook,
        rect: Rect::default(),
    }; APPS.len()];
    let mut y = u32::from(area.y);
    for (r, &row_h) in row_heights.iter().enumerate().take(rows) {
        let mut x = u32::from(area.x);
        for (c, &col_w) in cols.iter().enumerate().take(GRID_COLS) {
            let i = r * GRID_COLS + c;
            if i >= APPS.len() {
                break;
            }
            cells[i] = AppCell {
                app: APPS[i].id,
                rect: Rect::new(
                    clamp_u16(x),
                    clamp_u16(y),
                    clamp_u16(col_w),
                    clamp_u16(row_h),
                ),
            };
            x += col_w + gap_x;
        }
        y += row_h + gap_y;
    }
    cells
}

/// Which app cell (if any) contains point `x, y` — the touch hit
/// test. Points in the gaps return `None`.
pub fn app_at(cells: &[AppCell; APPS.len()], x: u16, y: u16) -> Option<AppId> {
    cells
        .iter()
        .find(|cell| cell.rect.contains(x, y))
        .map(|cell| cell.app)
}

/// Split `total` into `n` parts differing by at most 1; remainder to
/// the first parts, sum exactly `total`. (Local copy of the keypad's
/// helper — three lines, not worth a shared module.)
fn split_evenly(total: u32, n: usize) -> [u32; 4] {
    let mut parts = [0u32; 4];
    if n == 0 {
        return parts;
    }
    let base = total / n as u32;
    let rem = total % n as u32;
    for (i, part) in parts.iter_mut().enumerate().take(n) {
        *part = base + u32::from((i as u32) < rem);
    }
    parts
}

fn clamp_u16(v: u32) -> u16 {
    v.min(u32::from(u16::MAX)) as u16
}

/// Screens inside the ebook app.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EbookScreen {
    /// 书架 — book list.
    Shelf,
    /// 阅读 — reading page.
    Reading,
    /// 目录 — table of contents (opened from Reading).
    Toc,
    /// 设置 — settings (PIN, wake target, backlight, font…).
    Settings,
}

/// Top-level screens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    /// 锁屏 — PIN entry (only reachable with a PIN set).
    Lock,
    /// 主屏 — app grid.
    Home,
    Ebook(EbookScreen),
    /// 「敬请期待」 page for a reserved app slot.
    Placeholder(AppId),
}

/// Inputs to the navigation machine. Touch zones are resolved by the
/// caller (e.g. a tap on a grid cell arrives as
/// [`NavEvent::OpenApp`] via [`app_at`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavEvent {
    /// The PIN gate returned `Unlock` (or no PIN is set and the
    /// firmware skipped the lock screen — then this is a no-op).
    UnlockSucceeded,
    /// Tap on a home-grid cell.
    OpenApp(AppId),
    /// Shelf: open the selected book.
    OpenBook,
    /// Reading: open the table of contents.
    OpenToc,
    /// Toc: a chapter was chosen (jump there, back to Reading).
    TocJump,
    /// Open settings (from Shelf or Reading; Back returns there).
    OpenSettings,
    /// Back key/gesture: one level up (module docs).
    Back,
    /// Explicit lock request (e.g. power-button short press).
    /// Ignored when no PIN is set.
    Lock,
}

/// Result of [`Nav::handle`]: the screen to show now, and whether it
/// changed (redraw needed). Ignored events report the current screen
/// with `changed = false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NavOutcome {
    pub screen: Screen,
    pub changed: bool,
}

/// Navigation configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct NavConfig {
    /// Back on the home screen goes to the lock screen. Default
    /// `false` (Back at home is a no-op — accidental locks are
    /// annoying); mirrors `settings.home_back_locks`. Only takes
    /// effect when a PIN is set.
    pub home_back_locks: bool,
}

/// The navigation state machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Nav {
    screen: Screen,
    pin_enabled: bool,
    config: NavConfig,
    /// Where Settings' Back returns to (Shelf or Reading).
    settings_return: EbookScreen,
}

impl Nav {
    /// Boot destination: lock screen if a PIN is set, otherwise
    /// straight to the home screen (the default no-PIN policy).
    ///
    /// `pin_enabled` must be the firmware's resolved value:
    /// `settings.pin_enabled && credential.unpack().is_some()`.
    pub fn boot(pin_enabled: bool, config: NavConfig) -> Self {
        Self {
            screen: if pin_enabled {
                Screen::Lock
            } else {
                Screen::Home
            },
            pin_enabled,
            config,
            settings_return: EbookScreen::Shelf,
        }
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn pin_enabled(&self) -> bool {
        self.pin_enabled
    }

    /// Tell nav the PIN was set/cleared in settings (keeps
    /// [`NavEvent::Lock`] and home-Back behaviour in sync without
    /// rebuilding the machine mid-session).
    pub fn set_pin_enabled(&mut self, pin_enabled: bool) {
        self.pin_enabled = pin_enabled;
    }

    pub fn set_config(&mut self, config: NavConfig) {
        self.config = config;
    }

    /// Deep-sleep wake destination, per the user's
    /// [`WakeTarget`] setting. Returns the new screen.
    ///
    /// - `Reader` + a book is open → straight back to the reading
    ///   page, skipping the PIN even if one is set (that is the
    ///   point of the setting; see [`WakeTarget::Reader`]).
    /// - `Reader` + no book open → home screen.
    /// - `LockScreen` + PIN set → lock screen; the reading state
    ///   machine must not receive page turns until unlock.
    /// - `LockScreen` + no PIN → home screen (nothing to unlock).
    pub fn wake_from_deep_sleep(&mut self, target: WakeTarget, book_open: bool) -> Screen {
        self.screen = match target {
            WakeTarget::Reader if book_open => Screen::Ebook(EbookScreen::Reading),
            WakeTarget::Reader => Screen::Home,
            WakeTarget::LockScreen if self.pin_enabled => Screen::Lock,
            WakeTarget::LockScreen => Screen::Home,
        };
        self.screen
    }

    fn go(&mut self, screen: Screen) -> NavOutcome {
        let changed = screen != self.screen;
        self.screen = screen;
        NavOutcome { screen, changed }
    }

    fn ignored(&self) -> NavOutcome {
        NavOutcome {
            screen: self.screen,
            changed: false,
        }
    }

    /// Advance the machine.
    pub fn handle(&mut self, event: NavEvent) -> NavOutcome {
        use EbookScreen::*;
        use NavEvent::*;
        match (self.screen, event) {
            // ---- Lock ----
            (Screen::Lock, UnlockSucceeded) => self.go(Screen::Home),
            (Screen::Lock, _) => self.ignored(),

            // ---- Home ----
            (Screen::Home, OpenApp(app)) => {
                if app_entry(app).placeholder {
                    self.go(Screen::Placeholder(app))
                } else {
                    // Ebook is the only non-placeholder app today; a
                    // future real app gets its own Screen variant.
                    self.go(Screen::Ebook(Shelf))
                }
            }
            (Screen::Home, Back) => {
                if self.config.home_back_locks && self.pin_enabled {
                    self.go(Screen::Lock)
                } else {
                    self.ignored()
                }
            }
            (Screen::Home, Lock) if self.pin_enabled => self.go(Screen::Lock),
            (Screen::Home, _) => self.ignored(),

            // ---- Placeholder app ----
            (Screen::Placeholder(_), Back) => self.go(Screen::Home),
            (Screen::Placeholder(_), Lock) if self.pin_enabled => self.go(Screen::Lock),
            (Screen::Placeholder(_), _) => self.ignored(),

            // ---- Ebook ----
            (Screen::Ebook(Shelf), OpenBook) => self.go(Screen::Ebook(Reading)),
            (Screen::Ebook(Shelf), Back) => self.go(Screen::Home),
            (Screen::Ebook(Reading), OpenToc) => self.go(Screen::Ebook(Toc)),
            (Screen::Ebook(Reading), Back) => self.go(Screen::Ebook(Shelf)),
            (Screen::Ebook(Toc), TocJump | Back) => self.go(Screen::Ebook(Reading)),
            (Screen::Ebook(from @ (Shelf | Reading)), OpenSettings) => {
                self.settings_return = from;
                self.go(Screen::Ebook(Settings))
            }
            (Screen::Ebook(Settings), Back) => {
                let back = self.settings_return;
                self.go(Screen::Ebook(back))
            }
            (Screen::Ebook(_), Lock) if self.pin_enabled => self.go(Screen::Lock),
            (Screen::Ebook(_), _) => self.ignored(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nav_no_pin() -> Nav {
        Nav::boot(false, NavConfig::default())
    }

    fn nav_with_pin() -> Nav {
        Nav::boot(true, NavConfig::default())
    }

    #[test]
    fn registry_ebook_first_then_placeholders() {
        assert_eq!(APPS.len(), 4);
        assert_eq!(APPS[0].id, AppId::Ebook);
        assert_eq!(APPS[0].name, "电子书");
        assert!(!APPS[0].placeholder);
        for entry in &APPS[1..] {
            assert!(entry.placeholder, "{} is a reserved slot", entry.name);
        }
        assert_eq!(app_entry(AppId::Game2048).name, "2048");
        // Ids unique.
        for (i, a) in APPS.iter().enumerate() {
            for b in &APPS[i + 1..] {
                assert_ne!(a.id, b.id);
            }
        }
    }

    #[test]
    fn default_grid_cells_are_big_and_inside_screen() {
        let cells = layout_app_grid(home_grid_area(), DEFAULT_GRID_GAP_PX);
        for cell in &cells {
            assert!(
                cell.rect.w >= MIN_APP_CELL_PX && cell.rect.h >= MIN_APP_CELL_PX,
                "{cell:?} below {MIN_APP_CELL_PX}px"
            );
            assert!(cell.rect.right() <= SCREEN_W_PX);
            assert!(cell.rect.bottom() <= SCREEN_H_PX);
        }
        // 292px area at (14, 96), 12px gap → 140px cells exactly;
        // grid spans y 96..388, leaving the hint band below.
        assert_eq!((cells[0].rect.w, cells[0].rect.h), (140, 140));
        assert_eq!((cells[0].rect.x, cells[0].rect.y), (14, 96));
        assert_eq!(cells[3].rect.bottom(), 388);
        // Row-major order matches the registry; gaps are real.
        assert_eq!(cells[0].app, AppId::Ebook);
        assert_eq!(cells[1].app, AppId::Game2048);
        assert_eq!(
            cells[2].rect.y - cells[0].rect.bottom(),
            DEFAULT_GRID_GAP_PX
        );
        assert_eq!(cells[1].rect.x - cells[0].rect.right(), DEFAULT_GRID_GAP_PX);
        // No overlaps.
        for (i, a) in cells.iter().enumerate() {
            for b in &cells[i + 1..] {
                let overlap = a.rect.x < b.rect.right()
                    && b.rect.x < a.rect.right()
                    && a.rect.y < b.rect.bottom()
                    && b.rect.y < a.rect.bottom();
                assert!(!overlap, "{a:?} overlaps {b:?}");
            }
        }
    }

    #[test]
    fn grid_hit_test_and_gaps() {
        let cells = layout_app_grid(home_grid_area(), DEFAULT_GRID_GAP_PX);
        let ebook = cells[0].rect;
        assert_eq!(
            app_at(&cells, ebook.x + ebook.w / 2, ebook.y + ebook.h / 2),
            Some(AppId::Ebook)
        );
        let last = cells[3].rect;
        assert_eq!(app_at(&cells, last.x + 1, last.y + 1), Some(AppId::Utility));
        // In the vertical gap between columns: nothing.
        assert_eq!(app_at(&cells, ebook.right() + 4, ebook.y + 10), None);
        // Above the grid (title band): nothing.
        assert_eq!(app_at(&cells, 160, 10), None);
    }

    #[test]
    fn grid_fills_area_exactly_and_degenerate_area_is_safe() {
        // Odd sizes: remainder distribution still fills exactly.
        let area = Rect::new(0, 0, 321, 479);
        let cells = layout_app_grid(area, 7);
        assert_eq!(cells[1].rect.right(), 321);
        assert_eq!(cells[3].rect.bottom(), 479);
        // Degenerate areas must not panic or overflow.
        for area in [
            Rect::new(0, 0, 0, 0),
            Rect::new(0, 0, 1, 1),
            Rect::new(5, 5, 3, 200),
        ] {
            let cells = layout_app_grid(area, 16);
            for cell in &cells {
                assert!(cell.rect.right() <= area.right().max(cell.rect.x));
                assert!(cell.rect.bottom() <= area.bottom().max(cell.rect.y));
            }
        }
    }

    #[test]
    fn boot_without_pin_goes_straight_home() {
        assert_eq!(nav_no_pin().screen(), Screen::Home);
        assert_eq!(nav_with_pin().screen(), Screen::Lock);
    }

    #[test]
    fn lock_only_opens_on_unlock() {
        let mut nav = nav_with_pin();
        for event in [
            NavEvent::OpenApp(AppId::Ebook),
            NavEvent::Back,
            NavEvent::OpenBook,
            NavEvent::Lock,
        ] {
            let outcome = nav.handle(event);
            assert_eq!(outcome.screen, Screen::Lock);
            assert!(!outcome.changed);
        }
        let outcome = nav.handle(NavEvent::UnlockSucceeded);
        assert_eq!(outcome.screen, Screen::Home);
        assert!(outcome.changed);
        // Unlock again at home: no-op.
        assert!(!nav.handle(NavEvent::UnlockSucceeded).changed);
    }

    #[test]
    fn ebook_flow_and_back_hierarchy() {
        let mut nav = nav_no_pin();
        assert_eq!(
            nav.handle(NavEvent::OpenApp(AppId::Ebook)).screen,
            Screen::Ebook(EbookScreen::Shelf)
        );
        assert_eq!(
            nav.handle(NavEvent::OpenBook).screen,
            Screen::Ebook(EbookScreen::Reading)
        );
        assert_eq!(
            nav.handle(NavEvent::OpenToc).screen,
            Screen::Ebook(EbookScreen::Toc)
        );
        // Chapter chosen in TOC → back to reading.
        assert_eq!(
            nav.handle(NavEvent::TocJump).screen,
            Screen::Ebook(EbookScreen::Reading)
        );
        // Reading → Shelf → Home, one level per Back.
        assert_eq!(
            nav.handle(NavEvent::Back).screen,
            Screen::Ebook(EbookScreen::Shelf)
        );
        assert_eq!(nav.handle(NavEvent::Back).screen, Screen::Home);
        // Home Back with default config: no-op (no PIN anyway).
        let outcome = nav.handle(NavEvent::Back);
        assert_eq!(outcome.screen, Screen::Home);
        assert!(!outcome.changed);
    }

    #[test]
    fn toc_back_returns_to_reading() {
        let mut nav = nav_no_pin();
        nav.handle(NavEvent::OpenApp(AppId::Ebook));
        nav.handle(NavEvent::OpenBook);
        nav.handle(NavEvent::OpenToc);
        assert_eq!(
            nav.handle(NavEvent::Back).screen,
            Screen::Ebook(EbookScreen::Reading)
        );
    }

    #[test]
    fn placeholder_apps_show_coming_soon_and_back_home() {
        let mut nav = nav_no_pin();
        for app in [AppId::Game2048, AppId::MiniGame, AppId::Utility] {
            assert_eq!(
                nav.handle(NavEvent::OpenApp(app)).screen,
                Screen::Placeholder(app)
            );
            // Nothing else works on the placeholder page.
            assert!(!nav.handle(NavEvent::OpenBook).changed);
            assert_eq!(nav.handle(NavEvent::Back).screen, Screen::Home);
        }
    }

    #[test]
    fn settings_back_returns_to_where_it_opened() {
        let mut nav = nav_no_pin();
        nav.handle(NavEvent::OpenApp(AppId::Ebook));
        // From Shelf.
        assert_eq!(
            nav.handle(NavEvent::OpenSettings).screen,
            Screen::Ebook(EbookScreen::Settings)
        );
        assert_eq!(
            nav.handle(NavEvent::Back).screen,
            Screen::Ebook(EbookScreen::Shelf)
        );
        // From Reading.
        nav.handle(NavEvent::OpenBook);
        nav.handle(NavEvent::OpenSettings);
        assert_eq!(
            nav.handle(NavEvent::Back).screen,
            Screen::Ebook(EbookScreen::Reading)
        );
        // Settings does not open from Toc/Home/Placeholder.
        nav.handle(NavEvent::OpenToc);
        assert!(!nav.handle(NavEvent::OpenSettings).changed);
    }

    #[test]
    fn home_back_locks_only_when_configured_and_pin_set() {
        // Configured + PIN: locks.
        let mut nav = Nav::boot(
            true,
            NavConfig {
                home_back_locks: true,
            },
        );
        nav.handle(NavEvent::UnlockSucceeded);
        assert_eq!(nav.handle(NavEvent::Back).screen, Screen::Lock);
        // Configured but no PIN: nothing to lock to.
        let mut nav = Nav::boot(
            false,
            NavConfig {
                home_back_locks: true,
            },
        );
        let outcome = nav.handle(NavEvent::Back);
        assert_eq!(outcome.screen, Screen::Home);
        assert!(!outcome.changed);
        // PIN set but not configured: Back at home is a no-op.
        let mut nav = nav_with_pin();
        nav.handle(NavEvent::UnlockSucceeded);
        assert!(!nav.handle(NavEvent::Back).changed);
    }

    #[test]
    fn explicit_lock_requires_pin() {
        let mut nav = nav_no_pin();
        nav.handle(NavEvent::OpenApp(AppId::Ebook));
        nav.handle(NavEvent::OpenBook);
        let outcome = nav.handle(NavEvent::Lock);
        assert_eq!(outcome.screen, Screen::Ebook(EbookScreen::Reading));
        assert!(!outcome.changed);

        let mut nav = nav_with_pin();
        nav.handle(NavEvent::UnlockSucceeded);
        nav.handle(NavEvent::OpenApp(AppId::Ebook));
        assert_eq!(nav.handle(NavEvent::Lock).screen, Screen::Lock);
        // Unlock lands on Home, not back in the book (deep-sleep wake
        // to Reader is the resume path, not manual lock).
        assert_eq!(nav.handle(NavEvent::UnlockSucceeded).screen, Screen::Home);
    }

    #[test]
    fn pin_set_and_cleared_mid_session() {
        let mut nav = nav_no_pin();
        assert!(!nav.handle(NavEvent::Lock).changed);
        nav.set_pin_enabled(true);
        assert_eq!(nav.handle(NavEvent::Lock).screen, Screen::Lock);
        nav.handle(NavEvent::UnlockSucceeded);
        nav.set_pin_enabled(false);
        assert!(!nav.handle(NavEvent::Lock).changed);
    }

    #[test]
    fn wake_target_decides_deep_sleep_destination() {
        // Default Reader + book open → reading page, PIN skipped
        // even though one is set.
        let mut nav = nav_with_pin();
        nav.handle(NavEvent::UnlockSucceeded);
        nav.handle(NavEvent::OpenApp(AppId::Ebook));
        nav.handle(NavEvent::OpenBook);
        assert_eq!(
            nav.wake_from_deep_sleep(WakeTarget::Reader, true),
            Screen::Ebook(EbookScreen::Reading)
        );
        // Reader but no book open → home.
        assert_eq!(
            nav.wake_from_deep_sleep(WakeTarget::Reader, false),
            Screen::Home
        );
        // LockScreen + PIN → lock; unlock → home.
        assert_eq!(
            nav.wake_from_deep_sleep(WakeTarget::LockScreen, true),
            Screen::Lock
        );
        assert_eq!(nav.handle(NavEvent::UnlockSucceeded).screen, Screen::Home);
        // LockScreen but no PIN → home (nothing to unlock).
        let mut nav = nav_no_pin();
        assert_eq!(
            nav.wake_from_deep_sleep(WakeTarget::LockScreen, true),
            Screen::Home
        );
    }

    #[test]
    fn invalid_transitions_are_ignored_not_panics() {
        let mut nav = nav_no_pin();
        for event in [
            NavEvent::OpenBook,
            NavEvent::OpenToc,
            NavEvent::TocJump,
            NavEvent::OpenSettings,
        ] {
            let outcome = nav.handle(event);
            assert_eq!(outcome.screen, Screen::Home);
            assert!(!outcome.changed);
        }
        // OpenApp inside the ebook does not teleport.
        nav.handle(NavEvent::OpenApp(AppId::Ebook));
        let outcome = nav.handle(NavEvent::OpenApp(AppId::Game2048));
        assert_eq!(outcome.screen, Screen::Ebook(EbookScreen::Shelf));
        assert!(!outcome.changed);
    }
}
