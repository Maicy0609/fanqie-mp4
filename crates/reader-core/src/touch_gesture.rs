//! 语义手势层类型：指针层去抖在 [`crate::touch_filter`]
//! （Down/Move/Up），固件把指针事件翻译成语义手势
//! （Tap/长按/滑动）再分发。阈值单一来源在此。

/// 长按阈值。
pub const LONG_PRESS_MS: u64 = 500;
/// 点按允许的最大按下→抬起位移（滑出取消）。
pub const TAP_SLOP_PX: i32 = 24;
/// 滑动最小位移。
pub const SWIPE_MIN_PX: i32 = 48;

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
