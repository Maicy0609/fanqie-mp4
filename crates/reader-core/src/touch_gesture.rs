//! 触摸事件层：Down/Move/Up + 长按 + 滑动 + 去抖（单一来源）。
//!
//! 原主循环是「读到点就分发 + 阻塞等抬起」：手指抖动/报点
//! 短暂丢失会被误判松开再按下，一次点按变两三次输入。
//! 本状态机按成熟 indev 做法（LVGL/ESP-IDF esp_lcd_touch 的
//! 按下/抬起状态机原则，自写实现、未抄代码）：
//! - Down 立即报（按下高亮反馈不等抬起）；
//! - 抬起须连续 [`UP_CONFIRM_SAMPLES`] 次无点才确认，抖动
//!   丢点不误判；
//! - Tap 在确认抬起时才触发，且按下/抬起位移须在
//!   [`TAP_SLOP_PX`] 内（滑出控件/滑动取消点按）；
//! - 按住满 [`LONG_PRESS_MS`] 报 LongPress（只报一次），
//!   之后抬起不再报 Tap；
//! - 位移超 [`SWIPE_MIN_PX`] 报 Swipe（方向按主轴），
//!   之后抬起不再报 Tap。

/// 长按阈值。
pub const LONG_PRESS_MS: u64 = 500;
/// 点按允许的最大按下→抬起位移（滑出取消）。
pub const TAP_SLOP_PX: i32 = 24;
/// 滑动最小位移。
pub const SWIPE_MIN_PX: i32 = 48;
/// 抬起确认所需连续无点采样数（去抖）。
pub const UP_CONFIRM_SAMPLES: u8 = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchPoint {
    pub x: u16,
    pub y: u16,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwipeDir {
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// 按下（高亮反馈用，不触发动作）。
    Down(TouchPoint),
    /// 按住移动（位移超 slop 后）。
    Move(TouchPoint),
    /// 点按确认（抬起且在 slop 内、未长按/滑动）。
    Tap(TouchPoint),
    /// 长按（按住满 500ms，只报一次）。
    LongPress(TouchPoint),
    /// 滑动（位移超阈值，只报一次）。
    Swipe(SwipeDir),
    /// 抬起确认（长按/滑动/取消后的收尾，无动作语义）。
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Pressed {
        start: TouchPoint,
        last: TouchPoint,
        since_ms: u64,
        long_fired: bool,
        swipe_fired: bool,
        up_misses: u8,
    },
}

/// 手势识别器：每 tick 喂一次采样（None=无点）。
#[derive(Debug, Clone)]
pub struct GestureRecognizer {
    phase: Phase,
}

impl Default for GestureRecognizer {
    fn default() -> Self {
        Self::new()
    }
}

impl GestureRecognizer {
    pub fn new() -> Self {
        Self { phase: Phase::Idle }
    }

    pub fn is_pressed(&self) -> bool {
        matches!(self.phase, Phase::Pressed { .. })
    }

    /// 喂采样，返回本 tick 产生的手势（至多一个）。
    pub fn feed(&mut self, point: Option<TouchPoint>, now_ms: u64) -> Option<Gesture> {
        match self.phase {
            Phase::Idle => match point {
                Some(p) => {
                    self.phase = Phase::Pressed {
                        start: p,
                        last: p,
                        since_ms: now_ms,
                        long_fired: false,
                        swipe_fired: false,
                        up_misses: 0,
                    };
                    Some(Gesture::Down(p))
                }
                None => None,
            },
            Phase::Pressed {
                start,
                last,
                since_ms,
                long_fired,
                swipe_fired,
                up_misses,
            } => match point {
                Some(p) => {
                    let dx = i32::from(p.x) - i32::from(start.x);
                    let dy = i32::from(p.y) - i32::from(start.y);
                    let dist = dx.abs().max(dy.abs());
                    let mut gesture = None;
                    let mut long_fired = long_fired;
                    let mut swipe_fired = swipe_fired;
                    if !swipe_fired && dist >= SWIPE_MIN_PX {
                        swipe_fired = true;
                        gesture = Some(Gesture::Swipe(if dx.abs() >= dy.abs() {
                            if dx > 0 {
                                SwipeDir::Right
                            } else {
                                SwipeDir::Left
                            }
                        } else if dy > 0 {
                            SwipeDir::Down
                        } else {
                            SwipeDir::Up
                        }));
                    } else if !long_fired
                        && !swipe_fired
                        && dist <= TAP_SLOP_PX
                        && now_ms.saturating_sub(since_ms) >= LONG_PRESS_MS
                    {
                        long_fired = true;
                        gesture = Some(Gesture::LongPress(p));
                    } else if dist > TAP_SLOP_PX && p != last {
                        gesture = Some(Gesture::Move(p));
                    }
                    self.phase = Phase::Pressed {
                        start,
                        last: p,
                        since_ms,
                        long_fired,
                        swipe_fired,
                        up_misses: 0,
                    };
                    gesture
                }
                None => {
                    let misses = up_misses + 1;
                    if misses < UP_CONFIRM_SAMPLES {
                        self.phase = Phase::Pressed {
                            start,
                            last,
                            since_ms,
                            long_fired,
                            swipe_fired,
                            up_misses: misses,
                        };
                        return None;
                    }
                    self.phase = Phase::Idle;
                    let dx = i32::from(last.x) - i32::from(start.x);
                    let dy = i32::from(last.y) - i32::from(start.y);
                    if long_fired || swipe_fired || dx.abs().max(dy.abs()) > TAP_SLOP_PX {
                        Some(Gesture::Up)
                    } else {
                        Some(Gesture::Tap(last))
                    }
                }
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(x: u16, y: u16) -> Option<TouchPoint> {
        Some(TouchPoint { x, y })
    }

    #[test]
    fn jitter_dropouts_still_one_tap() {
        // Maicy 实测问题：点一下变两三次。抖动丢点不误判抬起。
        let mut g = GestureRecognizer::new();
        assert_eq!(
            g.feed(p(100, 100), 0),
            Some(Gesture::Down(TouchPoint { x: 100, y: 100 }))
        );
        assert_eq!(g.feed(None, 10), None);
        assert_eq!(g.feed(p(101, 100), 20), None);
        assert_eq!(g.feed(None, 30), None);
        assert_eq!(g.feed(None, 40), None);
        assert_eq!(g.feed(p(100, 101), 50), None);
        assert_eq!(g.feed(None, 60), None);
        assert_eq!(g.feed(None, 70), None);
        assert_eq!(
            g.feed(None, 80),
            Some(Gesture::Tap(TouchPoint { x: 100, y: 101 }))
        );
        assert_eq!(g.feed(None, 90), None);
    }

    #[test]
    fn long_press_fires_once_and_suppresses_tap() {
        let mut g = GestureRecognizer::new();
        g.feed(p(50, 50), 0);
        assert_eq!(g.feed(p(50, 50), 499), None);
        assert_eq!(
            g.feed(p(50, 50), 500),
            Some(Gesture::LongPress(TouchPoint { x: 50, y: 50 }))
        );
        assert_eq!(g.feed(p(50, 50), 700), None);
        g.feed(None, 710);
        g.feed(None, 720);
        assert_eq!(g.feed(None, 730), Some(Gesture::Up));
    }

    #[test]
    fn slide_out_cancels_tap_and_swipe_reports_dir() {
        let mut g = GestureRecognizer::new();
        g.feed(p(200, 240), 0);
        assert_eq!(
            g.feed(p(170, 240), 50),
            Some(Gesture::Move(TouchPoint { x: 170, y: 240 }))
        );
        assert_eq!(
            g.feed(p(140, 240), 100),
            Some(Gesture::Swipe(SwipeDir::Left))
        );
        g.feed(None, 110);
        g.feed(None, 120);
        assert_eq!(g.feed(None, 130), Some(Gesture::Up));
    }

    #[test]
    fn small_slide_out_no_tap() {
        let mut g = GestureRecognizer::new();
        g.feed(p(100, 100), 0);
        g.feed(p(130, 100), 50);
        g.feed(None, 60);
        g.feed(None, 70);
        assert_eq!(g.feed(None, 80), Some(Gesture::Up));
    }
}
