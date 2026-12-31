//! 防烧屏熄屏保护的纯逻辑状态机（Maicy 2026-12-31 要求）。
//!
//! ST77922 是 IPS LCD，真烧屏（永久残影）风险低，但长时间
//! 静态画面有暂时性残影（image persistence），且亮屏空转
//! 费电。机制：无操作达到设置档位（[`ScreenTimeout`]，
//! 默认 5 分钟）前 [`DIM_LEAD_MS`] 开始背光渐暗到正常亮度
//! 的 1/5，到点熄屏（固件关背光 + SLPIN，GRAM 保持）；
//! 渐暗期任意操作恢复全亮并重置计时，熄屏后触摸/按键
//! 只唤醒、吞掉这一次输入（不翻页不误触按钮），恢复原页。
//!
//! 本模块只判定阶段与目标亮度，不碰硬件：固件主循环每圈
//! 调 [`ScreenGuard::tick`] 并按返回的 [`ScreenPhase`] 驱动
//! 背光/SLPIN。下载/同步进行中由固件传 `busy=true`，计时
//! 冻结在活动点（不熄屏，进度横幅保持可见）；阅读翻页与
//! 其它屏点按都走 [`ScreenGuard::note_activity`] 重置计时。
//!
//! 与睡眠/电量模型的衔接：熄屏不是睡眠——CPU 仍在主循环
//! 轮询触摸（SLPIN 后触摸是否应答待实测，轮询本身不依赖
//! INT），电量按 [`crate::PowerState::ScreenOff`] 记账；
//! 已有的 light/deep sleep 状态机（SLEEP_ENABLED）独立，
//! 两者不互相触发，熄屏期间书签不重写（位置没变，唤醒
//! 回原页不需要落盘）。

use crate::settings::ScreenTimeout;

/// 熄屏前渐暗时长：到点前 15 秒开始变暗，给用户「要熄了」
/// 的可见提示，摸一下即恢复。1 分钟档同样 15 秒（不按比例
/// 缩短，提示时长一致才好形成肌肉记忆）。
pub const DIM_LEAD_MS: u64 = 15_000;
/// 渐暗终点亮度 = 正常亮度的 1/5（千分比整数除法），
/// 再低在 5% 正常亮度下只剩 1% 占空比、步进太粗。
pub const DIM_FLOOR_DIVISOR: u16 = 5;

/// 屏幕阶段。固件按此驱动硬件：`On` 正常亮度，
/// `Dimming` 把背光设到给定千分比，`Off` 关背光+SLPIN。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenPhase {
    /// 正常亮屏。
    On,
    /// 渐暗中：目标背光占空比（千分比，0..=1000）。
    Dimming { permille: u16 },
    /// 已熄屏（背光关 + 面板 SLPIN，GRAM 保持）。
    Off,
}

/// 熄屏保护状态机。时间用固件单调毫秒（开机起算），
/// 与锁屏冷却同一口径，不依赖 RTC。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScreenGuard {
    last_activity_ms: u64,
    off: bool,
}

impl ScreenGuard {
    pub fn new(now_ms: u64) -> Self {
        Self {
            last_activity_ms: now_ms,
            off: false,
        }
    }

    pub fn is_off(&self) -> bool {
        self.off
    }

    /// 用户操作（触摸点按/翻页/按键）：重置空闲计时。
    /// 返回 `true` 表示这次操作是熄屏唤醒——固件必须吞掉
    /// 它（只亮屏回原页，不把唤醒点按当翻页/按钮执行）。
    pub fn note_activity(&mut self, now_ms: u64) -> bool {
        let was_off = self.off;
        self.off = false;
        self.last_activity_ms = now_ms;
        was_off
    }

    /// 每圈判定。`normal_permille` 是正常背光占空比千分比
    /// （固件 DEFAULT_PERCENT=5% 即 50），渐暗在此基础上
    /// 线性降到 1/5。`busy`（下载/同步中）时冻结计时并
    /// 保持亮屏：把活动点推到现在，忙完后从零重新计时。
    pub fn tick(
        &mut self,
        now_ms: u64,
        timeout: ScreenTimeout,
        normal_permille: u16,
        busy: bool,
    ) -> ScreenPhase {
        if busy {
            // 忙碌期间不熄屏；若 somehow 已熄屏时进入忙碌
            // （同步只能由点按启动、点按先唤醒，正常到不了），
            // 也恢复亮屏让进度可见。
            self.off = false;
            self.last_activity_ms = now_ms;
            return ScreenPhase::On;
        }
        let Some(timeout_ms) = timeout.duration_ms() else {
            // 档位「关」：永不渐暗/熄屏；若刚从其它档位
            // 切过来且正熄屏，恢复亮屏。
            self.off = false;
            self.last_activity_ms = now_ms;
            return ScreenPhase::On;
        };
        if self.off {
            return ScreenPhase::Off;
        }
        let idle_ms = now_ms.saturating_sub(self.last_activity_ms);
        if idle_ms >= timeout_ms {
            self.off = true;
            return ScreenPhase::Off;
        }
        let dim_start_ms = timeout_ms.saturating_sub(DIM_LEAD_MS);
        if idle_ms < dim_start_ms {
            return ScreenPhase::On;
        }
        // 渐暗：dim_start 处 = 正常亮度，timeout 处 = 1/5，
        // 线性插值。normal 为 0（背光本就关）时恒 0。
        let floor = normal_permille / DIM_FLOOR_DIVISOR;
        let span = timeout_ms - dim_start_ms;
        let elapsed = idle_ms - dim_start_ms;
        let drop = u32::from(normal_permille - floor) * elapsed as u32 / span as u32;
        ScreenPhase::Dimming {
            permille: normal_permille - drop as u16,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NORMAL: u16 = 50; // 5% 正常亮度

    #[test]
    fn on_until_dim_lead_then_fades_then_off() {
        let mut g = ScreenGuard::new(0);
        let t = ScreenTimeout::Min5;
        let timeout = t.duration_ms().unwrap();
        assert_eq!(g.tick(0, t, NORMAL, false), ScreenPhase::On);
        assert_eq!(
            g.tick(timeout - DIM_LEAD_MS - 1, t, NORMAL, false),
            ScreenPhase::On
        );
        // 渐暗起点 = 正常亮度，中点约 (50+10)/2=30，
        // 到点前 1ms 接近下限 10。
        assert_eq!(
            g.tick(timeout - DIM_LEAD_MS, t, NORMAL, false),
            ScreenPhase::Dimming { permille: NORMAL }
        );
        assert_eq!(
            g.tick(timeout - DIM_LEAD_MS / 2, t, NORMAL, false),
            ScreenPhase::Dimming { permille: 30 }
        );
        let near = g.tick(timeout - 1, t, NORMAL, false);
        assert!(
            matches!(near, ScreenPhase::Dimming { permille: 10..=11 }),
            "{near:?}"
        );
        assert_eq!(g.tick(timeout, t, NORMAL, false), ScreenPhase::Off);
        assert!(g.is_off());
        // 熄屏后持续 Off，不因时间流逝自恢复。
        assert_eq!(
            g.tick(timeout + 3_600_000, t, NORMAL, false),
            ScreenPhase::Off
        );
    }

    #[test]
    fn activity_during_dimming_restores_and_resets() {
        let mut g = ScreenGuard::new(0);
        let t = ScreenTimeout::Min1;
        let timeout = t.duration_ms().unwrap();
        assert!(matches!(
            g.tick(timeout - 1_000, t, NORMAL, false),
            ScreenPhase::Dimming { .. }
        ));
        // 渐暗期操作：不是唤醒（返回 false，照常执行），
        // 计时从这次操作重新起算。
        assert!(!g.note_activity(timeout - 1_000));
        assert_eq!(g.tick(timeout - 1_000, t, NORMAL, false), ScreenPhase::On);
        assert_eq!(
            g.tick(
                timeout - 1_000 + timeout - DIM_LEAD_MS - 1,
                t,
                NORMAL,
                false
            ),
            ScreenPhase::On
        );
    }

    #[test]
    fn wake_tap_is_swallowed_once() {
        let mut g = ScreenGuard::new(0);
        let t = ScreenTimeout::Min3;
        let timeout = t.duration_ms().unwrap();
        assert_eq!(g.tick(timeout, t, NORMAL, false), ScreenPhase::Off);
        // 熄屏后第一次操作 = 唤醒，固件吞掉；第二次正常。
        assert!(g.note_activity(timeout + 5_000));
        assert!(!g.is_off());
        assert!(!g.note_activity(timeout + 6_000));
        assert_eq!(g.tick(timeout + 6_000, t, NORMAL, false), ScreenPhase::On);
    }

    #[test]
    fn busy_freezes_timer_and_never_dims() {
        let mut g = ScreenGuard::new(0);
        let t = ScreenTimeout::Min1;
        let timeout = t.duration_ms().unwrap();
        // 下载/同步中远超超时也不熄屏。
        for now in [timeout, timeout * 2, timeout * 10] {
            assert_eq!(g.tick(now, t, NORMAL, true), ScreenPhase::On);
        }
        // 忙完后从忙碌结束点重新计时，不立即熄屏。
        let end = timeout * 10;
        assert_eq!(
            g.tick(end + timeout - DIM_LEAD_MS - 1, t, NORMAL, false),
            ScreenPhase::On
        );
        assert_eq!(g.tick(end + timeout, t, NORMAL, false), ScreenPhase::Off);
    }

    #[test]
    fn off_option_never_dims_or_offs() {
        let mut g = ScreenGuard::new(0);
        for now in [0, 60_000, 3_600_000, u64::MAX / 2] {
            assert_eq!(
                g.tick(now, ScreenTimeout::Off, NORMAL, false),
                ScreenPhase::On
            );
        }
        assert!(!g.is_off());
    }

    #[test]
    fn switching_to_off_option_wakes_screen() {
        // 熄屏状态下档位被改成「关」（设置页改档位本身是
        // 点按先唤醒，防御性口径）：tick 恢复亮屏。
        let mut g = ScreenGuard::new(0);
        let t = ScreenTimeout::Min1;
        assert_eq!(
            g.tick(t.duration_ms().unwrap(), t, NORMAL, false),
            ScreenPhase::Off
        );
        assert_eq!(
            g.tick(
                t.duration_ms().unwrap() + 1,
                ScreenTimeout::Off,
                NORMAL,
                false
            ),
            ScreenPhase::On
        );
        assert!(!g.is_off());
    }

    #[test]
    fn fade_is_monotonic_for_all_options() {
        for t in ScreenTimeout::ALL {
            let Some(timeout) = t.duration_ms() else {
                continue;
            };
            let mut g = ScreenGuard::new(0);
            let mut prev = NORMAL;
            let mut now = timeout - DIM_LEAD_MS;
            while now < timeout {
                match g.tick(now, t, NORMAL, false) {
                    ScreenPhase::Dimming { permille } => {
                        assert!(permille <= prev, "{t:?} at {now}: {permille} > {prev}");
                        assert!(permille >= NORMAL / DIM_FLOOR_DIVISOR);
                        prev = permille;
                    }
                    other => panic!("{t:?} at {now}: expected Dimming, got {other:?}"),
                }
                now += 500;
            }
        }
    }
}
