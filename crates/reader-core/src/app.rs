//! 统一屏幕状态机（UI 重构单一来源）。
//!
//! 历史上顶层流转在 [`crate::nav::Nav`]、子屏展开在固件
//! `main.rs` 的第二套 `Screen` 枚举，两边靠注释对齐、靠
//! 手工喂 NavEvent 防漂移。本模块把全部屏幕收进一个枚举：
//! - [`Screen`]：17 屏全集（锁屏/主屏/占位/电源/电子书子屏）。
//! - [`Screen::nav_screen`] / [`Screen::from_nav`]：与 Nav 顶层
//!   的映射只此一处。
//! - [`Screen::back_target`]：统一返回路径（静态可判定部分；
//!   设置返回书架还是阅读由 Nav 的 settings_return 决定、
//!   目录返回由 DirectoryOrigin 决定，见固件分发）。
//! - [`AppEvent`]：事件枚举，分发一处（固件 `dispatch_tap`）。
//! - [`AppState`]：screen + nav 集中持有，跳转显式经
//!   [`AppState::go`] / [`AppState::nav_event`]，禁止散落赋值
//!   后忘记同步 Nav。

use crate::nav::{AppId, EbookScreen, Nav, NavEvent, Screen as NavScreen};

/// 服务器地址键盘关闭后回哪屏（设置/Wi-Fi/同步三处都能进）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KbReturn {
    Settings,
    Wifi,
    Sync,
}

impl KbReturn {
    pub fn screen(self) -> Screen {
        match self {
            KbReturn::Settings => Screen::Settings,
            KbReturn::Wifi => Screen::Wifi,
            KbReturn::Sync => Screen::Sync,
        }
    }
}

/// 目录屏从哪进的（决定 Nav 事件与返回路径）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DirectoryOrigin {
    /// 阅读中间热区（Nav 已 OpenToc 到 Toc）。
    Reading,
    /// 书架「目录」键（Nav 仍在 Shelf，目录是书架子屏）。
    Shelf,
}

/// 全部屏幕（单一枚举，不再有固件侧第二套）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screen {
    Lock,
    Home,
    Placeholder(AppId),
    /// 电源菜单（主屏电源键：熄屏休眠/关机/返回）。
    Power,
    Reading,
    /// 阅读菜单 overlay（中区唤出：返回书架/目录/字号/设置/进度）。
    ReadingMenu,
    Directory,
    /// 读完下载提醒（不自动联网）。
    DownloadPrompt,
    Shelf,
    Search,
    SearchResults,
    Update,
    Settings,
    PinManage,
    PinSetup,
    Wifi,
    Sync,
    /// USB 串口传书（同步屏入口：等待/进度/完成，触摸取消）。
    UsbUpload,
    ServerKeyboard {
        return_to: KbReturn,
    },
    /// 危险操作二次确认（强制全下/关机/删书）。
    Confirm {
        action: ConfirmAction,
    },
}

/// 需二次确认的危险操作。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfirmAction {
    ForceAll,
    PowerOff,
    DeleteBook,
}

impl Screen {
    /// Nav 顶层屏 → 统一屏（Toc 即目录屏）。
    pub fn from_nav(screen: NavScreen) -> Self {
        match screen {
            NavScreen::Lock => Screen::Lock,
            NavScreen::Home => Screen::Home,
            NavScreen::Placeholder(app) => Screen::Placeholder(app),
            NavScreen::Ebook(EbookScreen::Shelf) => Screen::Shelf,
            NavScreen::Ebook(EbookScreen::Reading) => Screen::Reading,
            NavScreen::Ebook(EbookScreen::Toc) => Screen::Directory,
            NavScreen::Ebook(EbookScreen::Settings) => Screen::Settings,
        }
    }

    /// 统一屏 → Nav 顶层归属（子屏归其父屏，映射只此一处）。
    pub fn nav_screen(self) -> NavScreen {
        match self {
            Screen::Lock => NavScreen::Lock,
            Screen::Home | Screen::Power => NavScreen::Home,
            Screen::Placeholder(app) => NavScreen::Placeholder(app),
            Screen::Shelf | Screen::Search | Screen::SearchResults | Screen::Update => {
                NavScreen::Ebook(EbookScreen::Shelf)
            }
            Screen::Reading | Screen::ReadingMenu | Screen::DownloadPrompt => {
                NavScreen::Ebook(EbookScreen::Reading)
            }
            Screen::Directory => NavScreen::Ebook(EbookScreen::Toc),
            Screen::Settings
            | Screen::PinManage
            | Screen::PinSetup
            | Screen::Wifi
            | Screen::Sync
            | Screen::UsbUpload
            | Screen::ServerKeyboard { .. }
            | Screen::Confirm { .. } => NavScreen::Ebook(EbookScreen::Settings),
        }
    }

    /// 静态返回路径（None = 无静态返回：锁屏/主屏为根，
    /// 设置/目录的返回取决于进入来源，由 Nav/origin 决定）。
    pub fn back_target(self) -> Option<Screen> {
        match self {
            Screen::Lock | Screen::Home | Screen::Settings | Screen::Directory => None,
            Screen::Placeholder(_) | Screen::Power | Screen::Shelf => Some(Screen::Home),
            Screen::Reading | Screen::Search | Screen::SearchResults | Screen::Update => {
                Some(Screen::Shelf)
            }
            Screen::DownloadPrompt | Screen::ReadingMenu => Some(Screen::Reading),
            Screen::Confirm { action } => Some(match action {
                ConfirmAction::ForceAll => Screen::Update,
                ConfirmAction::PowerOff => Screen::Power,
                ConfirmAction::DeleteBook => Screen::Shelf,
            }),
            Screen::PinManage
            | Screen::PinSetup
            | Screen::Wifi
            | Screen::Sync
            | Screen::UsbUpload => Some(Screen::Settings),
            Screen::ServerKeyboard { return_to } => Some(return_to.screen()),
        }
    }

    pub fn is_reading(self) -> bool {
        self == Screen::Reading
    }
}

/// UI 事件（分发一处：固件 dispatch_tap / 主循环 tick）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AppEvent {
    Tap {
        x: u16,
        y: u16,
    },
    /// BOOT 键下降沿（阅读屏下一页 / 熄屏唤醒）。
    BootKey,
    /// 主循环节拍（防烧屏/空闲/周期重绘判定）。
    Tick {
        now_ms: u64,
    },
    /// 下载/同步进度变化（阻塞流程内回调重绘横幅）。
    DownloadProgress,
}

/// 集中状态：当前屏 + Nav。跳转只经 go/nav_event。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppState {
    screen: Screen,
    nav: Nav,
}

impl AppState {
    pub fn new(nav: Nav) -> Self {
        Self {
            screen: Screen::from_nav(nav.screen()),
            nav,
        }
    }

    pub fn screen(&self) -> Screen {
        self.screen
    }

    pub fn nav(&self) -> &Nav {
        &self.nav
    }

    pub fn nav_mut(&mut self) -> &mut Nav {
        &mut self.nav
    }

    /// 子屏跳转（不惊动 Nav 顶层，如 Shelf→Search）。
    pub fn go(&mut self, screen: Screen) -> Screen {
        self.screen = screen;
        screen
    }

    /// 顶层跳转：喂 NavEvent 并同步当前屏，防两边漂移。
    pub fn nav_event(&mut self, event: NavEvent) -> Screen {
        self.screen = Screen::from_nav(self.nav.handle(event).screen);
        self.screen
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::nav::NavConfig;

    const ALL: &[Screen] = &[
        Screen::Lock,
        Screen::Home,
        Screen::Power,
        Screen::Reading,
        Screen::Directory,
        Screen::DownloadPrompt,
        Screen::Shelf,
        Screen::Search,
        Screen::SearchResults,
        Screen::Update,
        Screen::Settings,
        Screen::PinManage,
        Screen::PinSetup,
        Screen::Wifi,
        Screen::Sync,
        Screen::UsbUpload,
        Screen::ServerKeyboard {
            return_to: KbReturn::Wifi,
        },
    ];

    #[test]
    fn nav_roundtrip_for_top_level_screens() {
        for nav in [
            NavScreen::Lock,
            NavScreen::Home,
            NavScreen::Ebook(EbookScreen::Shelf),
            NavScreen::Ebook(EbookScreen::Reading),
            NavScreen::Ebook(EbookScreen::Toc),
            NavScreen::Ebook(EbookScreen::Settings),
        ] {
            assert_eq!(Screen::from_nav(nav).nav_screen(), nav);
        }
    }

    #[test]
    fn back_paths_terminate_at_root() {
        for &start in ALL {
            let mut cur = start;
            for _ in 0..8 {
                match cur.back_target() {
                    Some(next) => cur = next,
                    None => break,
                }
            }
            assert!(
                matches!(
                    cur,
                    Screen::Lock | Screen::Home | Screen::Settings | Screen::Directory
                ),
                "{start:?} back chain ended at {cur:?}"
            );
        }
    }

    #[test]
    fn app_state_nav_event_keeps_screen_in_sync() {
        let mut app = AppState::new(Nav::boot(false, NavConfig::default()));
        assert_eq!(app.screen(), Screen::Home);
        assert_eq!(
            app.nav_event(NavEvent::OpenApp(AppId::Ebook)),
            Screen::Shelf
        );
        app.go(Screen::Search);
        assert_eq!(
            app.screen().nav_screen(),
            NavScreen::Ebook(EbookScreen::Shelf)
        );
        assert_eq!(app.nav_event(NavEvent::Back), Screen::Home);
    }
}
