//! 语义手势层：指针层去抖在 [`crate::touch_filter`]
//! （Down/Move/Up），本模块把指针事件翻译成语义手势
//! （Tap/长按/滑动）。纯逻辑可单测，固件只分发结果。
//!
//! Maicy 2027-01-01 真机：滑动做不到、只能点一下。
//! 病因叠加：①指针层跳变过滤吞快滑采样（已在
//! touch_filter 修）；②阅读屏 Down 即 Tap 翻页，滑动
//! 还没形成页已翻、语义上滑动被点按吞掉；③列表屏
//! 根本没接 Swipe 分发。现统一口径（手机惯例）：
//! Down 只给按下反馈，Tap 在 Up 确认（滑出取消），
//! Swipe 位移达阈值即在 Move 中触发不等抬起，
//! 快甩无 Move 时 Up 凭 Down 到 Up 位移补判 Swipe。

use crate::touch_filter::TouchEvent;

/// 长按阈值。
pub const LONG_PRESS_MS: u64 = 500;
/// 点按允许的最大按下→抬起位移（滑出取消）。
pub const TAP_SLOP_PX: i32 = 24;
/// 滑动最小位移。40px 约 6mm，真人有意滑动远超此，
/// 点按漂移远小于此；旧 48px 叠加采样稀疏更难触发。
pub const SWIPE_MIN_PX: i32 = 40;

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
    Down(TouchPoint),
    Move(TouchPoint),
    Tap(TouchPoint),
    LongPress(TouchPoint),
    Swipe(SwipeDir),
    Up,
}

#[derive(Debug, Clone, Copy)]
struct Press {
    x: u16,
    y: u16,
    down_at_ms: u64,
    long_fired: bool,
    swipe_fired: bool,
    cancelled: bool,
}

/// 语义手势识别器。一段按压至多一个语义结果
/// （Tap/LongPress/Swipe 三选一），不破坏去抖的
/// 「一次按压一次分发」。
#[derive(Debug, Default, Clone, Copy)]
pub struct GestureRecognizer {
    press: Option<Press>,
}

fn swipe_dir(dx: i32, dy: i32) -> Option<SwipeDir> {
    if dx.abs().max(dy.abs()) < SWIPE_MIN_PX {
        return None;
    }
    Some(if dx.abs() >= dy.abs() {
        if dx > 0 {
            SwipeDir::Right
        } else {
            SwipeDir::Left
        }
    } else if dy > 0 {
        SwipeDir::Down
    } else {
        SwipeDir::Up
    })
}

impl GestureRecognizer {
    pub fn new() -> Self {
        Self::default()
    }

    /// 喂指针事件，返回语义手势（Move 多数原样透传
    /// 供按下反馈跟随，达滑动阈值的那次改为 Swipe）。
    pub fn feed(&mut self, event: TouchEvent) -> Option<Gesture> {
        match event {
            TouchEvent::Down { x, y, at_ms } => {
                self.press = Some(Press {
                    x,
                    y,
                    down_at_ms: at_ms,
                    long_fired: false,
                    swipe_fired: false,
                    cancelled: false,
                });
                Some(Gesture::Down(TouchPoint { x, y }))
            }
            TouchEvent::Move { x, y, .. } => {
                let Some(press) = &mut self.press else {
                    return Some(Gesture::Move(TouchPoint { x, y }));
                };
                let dx = i32::from(x) - i32::from(press.x);
                let dy = i32::from(y) - i32::from(press.y);
                if dx.abs().max(dy.abs()) > TAP_SLOP_PX {
                    press.cancelled = true;
                }
                if !press.swipe_fired && !press.long_fired {
                    if let Some(dir) = swipe_dir(dx, dy) {
                        press.swipe_fired = true;
                        return Some(Gesture::Swipe(dir));
                    }
                }
                Some(Gesture::Move(TouchPoint { x, y }))
            }
            TouchEvent::Up { x, y, .. } => {
                let Some(press) = self.press.take() else {
                    return Some(Gesture::Up);
                };
                if press.long_fired || press.swipe_fired {
                    return Some(Gesture::Up);
                }
                // 快甩：无 Move 达阈值，但 Down 到 Up 位移
                // 已达滑动阈值，补判 Swipe 不误作点按。
                let dx = i32::from(x) - i32::from(press.x);
                let dy = i32::from(y) - i32::from(press.y);
                if let Some(dir) = swipe_dir(dx, dy) {
                    return Some(Gesture::Swipe(dir));
                }
                if press.cancelled {
                    return Some(Gesture::Up);
                }
                Some(Gesture::Tap(TouchPoint {
                    x: press.x,
                    y: press.y,
                }))
            }
        }
    }

    /// 主循环 tick 调：按住满阈值且未滑出/未滑动时
    /// 触发一次长按（不等抬起，真人习惯）。
    pub fn tick(&mut self, now_ms: u64) -> Option<Gesture> {
        let press = self.press.as_mut()?;
        if press.long_fired || press.swipe_fired || press.cancelled {
            return None;
        }
        if now_ms.saturating_sub(press.down_at_ms) < LONG_PRESS_MS {
            return None;
        }
        press.long_fired = true;
        Some(Gesture::LongPress(TouchPoint {
            x: press.x,
            y: press.y,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::touch_filter::TapFilter;
    use alloc::{vec, vec::Vec};

    /// 采样序列（5ms 节拍）过指针层+语义层全链，
    /// 模拟真机主循环，收集语义手势。
    fn run(samples: &[Option<(u16, u16)>]) -> Vec<Gesture> {
        let mut filter = TapFilter::new();
        let mut rec = GestureRecognizer::new();
        let mut out = Vec::new();
        for (i, s) in samples.iter().enumerate() {
            let now = i as u64 * 5;
            if let Some(ev) = filter.feed(now, *s) {
                if let Some(g) = rec.feed(ev) {
                    out.push(g);
                }
            }
            if let Some(g) = rec.tick(now) {
                out.push(g);
            }
        }
        out
    }

    fn semantic(samples: &[Option<(u16, u16)>]) -> Vec<Gesture> {
        run(samples)
            .into_iter()
            .filter(|g| {
                matches!(
                    g,
                    Gesture::Tap(_) | Gesture::Swipe(_) | Gesture::LongPress(_)
                )
            })
            .collect()
    }

    const N: Option<(u16, u16)> = None;

    #[test]
    fn tap_is_tap() {
        let mut seq = vec![Some((100, 200)); 10];
        seq.extend([N; 20]);
        assert_eq!(
            semantic(&seq),
            vec![Gesture::Tap(TouchPoint { x: 100, y: 200 })]
        );
    }

    #[test]
    fn slow_swipe_left() {
        // 慢滑：每采样 10px 左移 80px。
        let mut seq = vec![Some((240, 240)), Some((240, 240))];
        for x in (160..=230).rev().step_by(10) {
            seq.push(Some((x, 240)));
        }
        seq.extend([N; 20]);
        assert_eq!(semantic(&seq), vec![Gesture::Swipe(SwipeDir::Left)]);
    }

    #[test]
    fn fast_swipe_sparse_samples() {
        // 快滑：Down 后采样跳 80px（重绘阻塞），再一近点。
        let seq = [
            Some((240, 240)),
            Some((240, 240)),
            Some((160, 240)),
            Some((140, 240)),
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        assert_eq!(semantic(&seq), vec![Gesture::Swipe(SwipeDir::Left)]);
    }

    #[test]
    fn fast_flick_no_move() {
        // 快甩：只采到一个远点就抬起。
        let seq = [
            Some((240, 240)),
            Some((240, 240)),
            Some((150, 240)),
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        assert_eq!(semantic(&seq), vec![Gesture::Swipe(SwipeDir::Left)]);
    }

    #[test]
    fn swipe_up_for_list() {
        let mut seq = vec![Some((160, 360)), Some((160, 360))];
        for y in (280..=350).rev().step_by(10) {
            seq.push(Some((160, y)));
        }
        seq.extend([N; 20]);
        assert_eq!(semantic(&seq), vec![Gesture::Swipe(SwipeDir::Up)]);
    }

    #[test]
    fn slide_out_cancels_tap() {
        // 滑出 30px（超 slop、未达滑动）再抬起：无 Tap。
        let seq = [
            Some((100, 200)),
            Some((100, 200)),
            Some((115, 200)),
            Some((130, 200)),
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        assert!(semantic(&seq).is_empty(), "{:?}", semantic(&seq));
    }

    #[test]
    fn long_press_fires_while_held() {
        // 按住 600ms：长按在抬起前触发，抬起不再 Tap。
        let mut seq = vec![Some((100, 200)); 120];
        seq.extend([N; 20]);
        assert_eq!(
            semantic(&seq),
            vec![Gesture::LongPress(TouchPoint { x: 100, y: 200 })]
        );
    }

    #[test]
    fn bounce_still_one_tap() {
        // 去抖不回退：抬起抖动重报仍只一次 Tap。
        let p = Some((100, 200));
        let seq = [
            p, p, p, p, N, p, p, N, N, p, N, p, N, N, N, N, N, N, N, N, N, N,
        ];
        assert_eq!(semantic(&seq).len(), 1);
    }
}
