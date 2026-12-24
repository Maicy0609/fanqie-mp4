//! Reading state machine (scheme doc §5.3): pure logic, no hardware.
//!
//! The firmware feeds [`Event`]s in and executes the returned
//! [`Action`]s in order. Page index, rendering, NVS and sleep syscalls
//! all live outside; this module only decides *what should happen*.
//!
//! ```text
//!            OpenMenu                CloseMenu
//!   Reading ─────────► Menu ─────────────────► Reading
//!     │  ▲               │
//!     │  │ Wake/Touch    │ idle ≥ deep
//!     ▼  │               ▼
//!   LightSleepPending ──► LightSleep ──idle ≥ deep──► DeepSleep
//!     (SleepEntered)        ▲                            │
//!     └──── idle ≥ deep ────┴────────────────────────────┘
//!                                          Wake ──► Reading
//! ```
//!
//! Timing (configurable, defaults from §5.3 branch A):
//!
//! - Reading idle ≥ [`StateConfig::light_sleep_after_ms`] (default
//!   12 s, scheme range 10–15 s) → light sleep, panel keeps its GRAM
//!   image, backlight PWM kept alive at 5%.
//! - Idle ≥ [`StateConfig::deep_sleep_after_ms`] (default 30 s, measured
//!   from last activity, not from light-sleep entry) → backlight off,
//!   bookmark saved, deep sleep.
//!
//! Branch B (touch INT unusable, polling only): set
//! `light_sleep_enabled = false` and poll touch every
//! [`StateConfig::poll_interval_ms`] (default 200 ms) while Reading;
//! deep sleep still applies and wakes from the external RTC button.
//!
//! The caller owns the idle clock: it sends [`Event::IdleTick`] with
//! milliseconds since last activity (any touch/key/page turn resets its
//! counter; the state machine also treats those events as activity).
//! Tick granularity is the caller's choice — 250 ms–1 s is plenty, and
//! a tick that jumps past both thresholds goes straight to deep sleep.

use alloc::vec::Vec;

/// Default idle time before light sleep: 12 s (scheme range 10–15 s).
pub const DEFAULT_LIGHT_SLEEP_AFTER_MS: u64 = 12_000;
/// Default idle time before deep sleep: 30 s from last activity.
pub const DEFAULT_DEEP_SLEEP_AFTER_MS: u64 = 30_000;
/// Default touch poll interval for branch B (no usable touch INT).
pub const DEFAULT_POLL_INTERVAL_MS: u64 = 200;

/// Tunable timeouts. `light_sleep_after_ms` should be < deep; if it is
/// not, deep simply wins because it is checked first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StateConfig {
    pub light_sleep_after_ms: u64,
    pub deep_sleep_after_ms: u64,
    /// Branch A (touch INT wakes): `true`. Branch B (polling): `false`.
    pub light_sleep_enabled: bool,
    /// Touch polling interval when `light_sleep_enabled == false`.
    /// Informational for the firmware loop; the state machine itself
    /// does not schedule polls.
    pub poll_interval_ms: u64,
}

impl Default for StateConfig {
    fn default() -> Self {
        Self {
            light_sleep_after_ms: DEFAULT_LIGHT_SLEEP_AFTER_MS,
            deep_sleep_after_ms: DEFAULT_DEEP_SLEEP_AFTER_MS,
            light_sleep_enabled: true,
            poll_interval_ms: DEFAULT_POLL_INTERVAL_MS,
        }
    }
}

/// Machine states.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// Awake, showing a page.
    Reading,
    /// Awake, showing the menu / table of contents. Exempt from light
    /// sleep (the user is browsing), still subject to deep sleep.
    Menu,
    /// Light sleep requested ([`Action::EnterLightSleep`] emitted),
    /// waiting for the firmware to confirm via [`Event::SleepEntered`].
    /// A touch/wake here cancels back to Reading — this covers the
    /// race where the user taps just as the idle timer fires.
    LightSleepPending,
    /// In light sleep; panel keeps its image.
    LightSleep,
    /// In deep sleep; wake re-initialises the display from scratch.
    DeepSleep,
}

/// Inputs from the firmware. Touch *zones* are resolved by the caller:
/// a tap on the next-page zone arrives as [`Event::PageNext`], a tap
/// elsewhere as [`Event::Touch`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Event {
    PageNext,
    PagePrev,
    /// Generic touch / key activity (not a page turn).
    Touch,
    OpenMenu,
    CloseMenu,
    /// Periodic tick carrying milliseconds since last user activity.
    IdleTick {
        idle_ms: u64,
    },
    /// Wake source fired (touch INT in branch A, RTC button in branch B).
    Wake,
    /// Firmware confirms light sleep was actually entered.
    SleepEntered,
}

/// Outputs for the firmware to execute, in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Render the current page (full-frame refresh). After deep-sleep
    /// wake this is preceded by [`Action::ReinitializeDisplay`].
    RefreshPage,
    /// Show the menu / table of contents.
    ShowMenu,
    /// Pack the bookmark into one `u64` and commit it to NVS.
    /// Emitted after `RefreshPage` on page turns (scheme §5.4: write
    /// after the frame, the occasional NVS page-erase stall must not
    /// delay the flip), and before entering either sleep.
    WriteBookmark,
    /// Enter light sleep (keep GRAM image + backlight PWM alive).
    EnterLightSleep,
    /// Cancel a pending light-sleep entry.
    CancelLightSleep,
    /// Enter deep sleep.
    EnterDeepSleep,
    /// Turn the backlight off (before deep sleep).
    BacklightOff,
    /// Turn the backlight on (after the first frame post-deep-sleep).
    BacklightOn,
    /// Re-initialise LCD/touch after deep-sleep wake; do not assume the
    /// old frame survived.
    ReinitializeDisplay,
}

/// The state machine. Construct with [`ReadingState::new`], feed events
/// with [`ReadingState::handle`].
#[derive(Debug, Clone)]
pub struct ReadingState {
    config: StateConfig,
    state: State,
}

impl ReadingState {
    pub fn new(config: StateConfig) -> Self {
        Self {
            config,
            state: State::Reading,
        }
    }

    pub fn state(&self) -> State {
        self.state
    }

    pub fn config(&self) -> &StateConfig {
        &self.config
    }

    /// Advance the machine; returns actions for the firmware to execute
    /// in order (possibly none).
    pub fn handle(&mut self, event: Event) -> Vec<Action> {
        use Action::*;
        use Event::*;
        use State::*;
        match (self.state, event) {
            // ---- Reading ----
            (Reading, PageNext | PagePrev) => alloc::vec![RefreshPage, WriteBookmark],
            (Reading, Touch | Wake | SleepEntered) => Vec::new(),
            (Reading, OpenMenu) => {
                self.state = Menu;
                alloc::vec![ShowMenu]
            }
            (Reading, CloseMenu) => Vec::new(),
            (Reading, IdleTick { idle_ms }) => self.idle_from_awake(idle_ms, true),

            // ---- Menu ----
            (Menu, CloseMenu) => {
                self.state = Reading;
                alloc::vec![RefreshPage]
            }
            (Menu, OpenMenu | Touch | PageNext | PagePrev | Wake | SleepEntered) => Vec::new(),
            (Menu, IdleTick { idle_ms }) => self.idle_from_awake(idle_ms, false),

            // ---- LightSleepPending ----
            (LightSleepPending, SleepEntered) => {
                self.state = LightSleep;
                Vec::new()
            }
            (LightSleepPending, IdleTick { idle_ms }) => {
                if idle_ms >= self.config.deep_sleep_after_ms {
                    self.enter_deep_sleep()
                } else {
                    Vec::new()
                }
            }
            (LightSleepPending, Touch | Wake | PageNext | PagePrev | OpenMenu) => {
                // The tap that races the idle timer only wakes; it does
                // not also turn the page.
                self.state = Reading;
                alloc::vec![CancelLightSleep, RefreshPage]
            }
            (LightSleepPending, CloseMenu) => Vec::new(),

            // ---- LightSleep ----
            (LightSleep, IdleTick { idle_ms }) => {
                if idle_ms >= self.config.deep_sleep_after_ms {
                    self.enter_deep_sleep()
                } else {
                    Vec::new()
                }
            }
            (LightSleep, PageNext | PagePrev) => {
                // Touch INT wake flips the page (§5.3 branch A step 3):
                // caller has already advanced the page index.
                self.state = Reading;
                alloc::vec![RefreshPage, WriteBookmark]
            }
            (LightSleep, Touch | Wake) => {
                self.state = Reading;
                alloc::vec![RefreshPage]
            }
            (LightSleep, OpenMenu) => {
                self.state = Menu;
                alloc::vec![ShowMenu]
            }
            (LightSleep, CloseMenu | SleepEntered) => Vec::new(),

            // ---- DeepSleep ----
            (DeepSleep, Wake | Touch | PageNext | PagePrev) => {
                // Wake = full re-init + redraw, backlight last (§5.3
                // branch A step 5). The waking tap does not turn a page.
                self.state = Reading;
                alloc::vec![ReinitializeDisplay, RefreshPage, BacklightOn]
            }
            (DeepSleep, _) => Vec::new(),
        }
    }

    fn idle_from_awake(&mut self, idle_ms: u64, allow_light: bool) -> Vec<Action> {
        if idle_ms >= self.config.deep_sleep_after_ms {
            self.enter_deep_sleep()
        } else if allow_light
            && self.config.light_sleep_enabled
            && idle_ms >= self.config.light_sleep_after_ms
        {
            self.state = State::LightSleepPending;
            alloc::vec![Action::WriteBookmark, Action::EnterLightSleep]
        } else {
            Vec::new()
        }
    }

    fn enter_deep_sleep(&mut self) -> Vec<Action> {
        self.state = State::DeepSleep;
        alloc::vec![
            Action::WriteBookmark,
            Action::BacklightOff,
            Action::EnterDeepSleep
        ]
    }
}

impl Default for ReadingState {
    fn default() -> Self {
        Self::new(StateConfig::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn machine() -> ReadingState {
        ReadingState::default()
    }

    fn to_light_sleep(m: &mut ReadingState) {
        let actions = m.handle(Event::IdleTick {
            idle_ms: DEFAULT_LIGHT_SLEEP_AFTER_MS,
        });
        assert_eq!(
            actions,
            alloc::vec![Action::WriteBookmark, Action::EnterLightSleep]
        );
        assert_eq!(m.state(), State::LightSleepPending);
        assert!(m.handle(Event::SleepEntered).is_empty());
        assert_eq!(m.state(), State::LightSleep);
    }

    #[test]
    fn page_turn_refreshes_then_writes_bookmark() {
        let mut m = machine();
        assert_eq!(
            m.handle(Event::PageNext),
            alloc::vec![Action::RefreshPage, Action::WriteBookmark]
        );
        assert_eq!(m.state(), State::Reading);
        assert_eq!(
            m.handle(Event::PagePrev),
            alloc::vec![Action::RefreshPage, Action::WriteBookmark]
        );
        assert!(m.handle(Event::Touch).is_empty());
    }

    #[test]
    fn idle_below_threshold_stays_reading() {
        let mut m = machine();
        assert!(m
            .handle(Event::IdleTick {
                idle_ms: DEFAULT_LIGHT_SLEEP_AFTER_MS - 1
            })
            .is_empty());
        assert_eq!(m.state(), State::Reading);
    }

    #[test]
    fn idle_enters_light_sleep_then_wakes() {
        let mut m = machine();
        to_light_sleep(&mut m);
        // Still idle but below deep threshold: stay asleep.
        assert!(m.handle(Event::IdleTick { idle_ms: 20_000 }).is_empty());
        assert_eq!(m.state(), State::LightSleep);
        // Touch wake: back to reading, redraw (image may already be
        // there, refresh is harmless and keeps one code path).
        assert_eq!(m.handle(Event::Wake), alloc::vec![Action::RefreshPage]);
        assert_eq!(m.state(), State::Reading);
    }

    #[test]
    fn light_sleep_touch_turns_page() {
        let mut m = machine();
        to_light_sleep(&mut m);
        assert_eq!(
            m.handle(Event::PageNext),
            alloc::vec![Action::RefreshPage, Action::WriteBookmark]
        );
        assert_eq!(m.state(), State::Reading);
    }

    #[test]
    fn pending_light_sleep_can_be_cancelled() {
        let mut m = machine();
        m.handle(Event::IdleTick {
            idle_ms: DEFAULT_LIGHT_SLEEP_AFTER_MS,
        });
        assert_eq!(m.state(), State::LightSleepPending);
        assert_eq!(
            m.handle(Event::Touch),
            alloc::vec![Action::CancelLightSleep, Action::RefreshPage]
        );
        assert_eq!(m.state(), State::Reading);
    }

    #[test]
    fn long_idle_goes_deep_from_light_sleep() {
        let mut m = machine();
        to_light_sleep(&mut m);
        assert_eq!(
            m.handle(Event::IdleTick {
                idle_ms: DEFAULT_DEEP_SLEEP_AFTER_MS
            }),
            alloc::vec![
                Action::WriteBookmark,
                Action::BacklightOff,
                Action::EnterDeepSleep
            ]
        );
        assert_eq!(m.state(), State::DeepSleep);
    }

    #[test]
    fn tick_jumping_past_both_thresholds_goes_straight_deep() {
        let mut m = machine();
        let actions = m.handle(Event::IdleTick { idle_ms: 60_000 });
        assert_eq!(m.state(), State::DeepSleep);
        assert_eq!(actions.last(), Some(&Action::EnterDeepSleep));
    }

    #[test]
    fn deep_sleep_wake_reinitialises() {
        let mut m = machine();
        m.handle(Event::IdleTick { idle_ms: 30_000 });
        assert_eq!(m.state(), State::DeepSleep);
        // Idle ticks / menu events do nothing while deep asleep.
        assert!(m.handle(Event::IdleTick { idle_ms: 999_999 }).is_empty());
        assert!(m.handle(Event::OpenMenu).is_empty());
        assert_eq!(
            m.handle(Event::Wake),
            alloc::vec![
                Action::ReinitializeDisplay,
                Action::RefreshPage,
                Action::BacklightOn
            ]
        );
        assert_eq!(m.state(), State::Reading);
    }

    #[test]
    fn menu_flow_and_deep_sleep_from_menu() {
        let mut m = machine();
        assert_eq!(m.handle(Event::OpenMenu), alloc::vec![Action::ShowMenu]);
        assert_eq!(m.state(), State::Menu);
        // Menu is exempt from light sleep…
        assert!(m
            .handle(Event::IdleTick {
                idle_ms: DEFAULT_LIGHT_SLEEP_AFTER_MS + 5_000
            })
            .is_empty());
        assert_eq!(m.state(), State::Menu);
        // …but not from deep sleep.
        m.handle(Event::IdleTick {
            idle_ms: DEFAULT_DEEP_SLEEP_AFTER_MS,
        });
        assert_eq!(m.state(), State::DeepSleep);
        m.handle(Event::Wake);
        m.handle(Event::OpenMenu);
        assert_eq!(m.handle(Event::CloseMenu), alloc::vec![Action::RefreshPage]);
        assert_eq!(m.state(), State::Reading);
    }

    #[test]
    fn branch_b_polling_disables_light_sleep() {
        let config = StateConfig {
            light_sleep_enabled: false,
            ..StateConfig::default()
        };
        let mut m = ReadingState::new(config);
        assert!(m.handle(Event::IdleTick { idle_ms: 20_000 }).is_empty());
        assert_eq!(m.state(), State::Reading);
        m.handle(Event::IdleTick { idle_ms: 30_000 });
        assert_eq!(m.state(), State::DeepSleep);
    }

    #[test]
    fn custom_timeouts() {
        let config = StateConfig {
            light_sleep_after_ms: 10_000,
            deep_sleep_after_ms: 45_000,
            ..StateConfig::default()
        };
        let mut m = ReadingState::new(config);
        assert!(m.handle(Event::IdleTick { idle_ms: 9_999 }).is_empty());
        m.handle(Event::IdleTick { idle_ms: 10_000 });
        assert_eq!(m.state(), State::LightSleepPending);
        m.handle(Event::SleepEntered);
        assert!(m.handle(Event::IdleTick { idle_ms: 44_999 }).is_empty());
        m.handle(Event::IdleTick { idle_ms: 45_000 });
        assert_eq!(m.state(), State::DeepSleep);
    }
}
