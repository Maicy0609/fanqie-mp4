//! 点按去抖状态机（Maicy 2027-01-01 真机反馈：点一下
//! 被当两三次输入）。
//!
//! 病因：旧逻辑分发后阻塞等抬起，`while poll().is_some()`
//! 一次空读就判定抬起。手指抬起瞬间电容触摸芯片的报点
//! 会抖动/短暂丢失后重报（接触面积渐变、阈值附近反复
//! 跨越），空读后重报的点被主循环当成新一次点按，于是
//! 一次点按连翻两三页/连按两三次键。分发本身没有冷却，
//! INT 边沿一次按压有 20~30 个脉冲也帮不上忙——边沿只
//! 说明「该读 I2C 了」，不是点按事件。
//!
//! 成熟方案的共同原则（只取原则自写，未抄代码）：
//! LVGL indev 把输入建模为 pressed/released 持续状态、
//! 由状态边沿产生 click，而不是每个采样点都是事件；
//! ESP-IDF esp_lcd_touch 同理只报当前点集、按下/抬起
//! 判定归上层状态机。本模块即该上层状态机：
//!
//! - 按下需稳定：连续 2 个采样点且坐标不跳变才分发
//!   一次（主循环约 5ms 一采样，代价约 5ms，远低于
//!   人体感知；单采样幽灵点直接丢弃）；
//! - 一次按压只分发一次：分发后进入 Pressed，抬起
//!   确认前任何重报点都不再分发；
//! - 抬起需确认：连续 3 次空读且距最后报点 ≥20ms
//!   才算抬起，抖动空读（1~2 次）不放行；
//! - 抬起后冷却 50ms：冷却内开始的按压整段抑制
//!   （等它抬起确认后才恢复），挡抬起尾巴的重报。
//!   取值理由（2027-01-01 真机复测「触摸依旧不灵敏」
//!   后下调，原 150ms）：抬起确认 20ms + 冷却 50ms =
//!   手指干净离开约 70ms 即接受下一次点按，连点周期
//!   约 120ms（约 8 次/秒）不被吞；抖动重报发生在
//!   抬起确认前后的几十毫秒内，50ms 仍覆盖。原
//!   180ms 死区下快速连点（翻页/PIN）整段被抑制，
//!   体感即「点了没反应」。
//! - 坐标跳变过滤：候选期跳变 >32px 视为新候选
//!   重新计数，Pressed 期跳变点（第二指/多点报告
//!   换点）忽略、不移动锚点。
//!
//! 本模块只吃采样、吐指针事件，不碰硬件：固件主循环
//! 每圈把 `poll()` 结果喂进来，每采样至多一个事件。
//!
//! 事件分层（与 UI 重构同层协调，勿再造第二套）：
//! 本模块 [`TouchEvent`] 是指针层（Down/Move/Up，供
//! 按下反馈、长按计时、滑动/滑出取消识别）；语义层
//! 点按（UI 重构的 AppEvent::Tap）由固件翻译——
//! 阅读屏 Down 即触发保翻页速度，其余屏 Up 时若未
//! 滑出取消才翻译成一次 Tap（按钮抬起确认，滑出
//! 取消，标准按钮语义）。抑制段（冷却/唤醒）不产生
//! 任何事件，Down/Up 必然成对。

/// 按下稳定所需连续采样数。
pub const PRESS_CONFIRM_SAMPLES: u8 = 2;
/// 可疑样本（贴边/多点/area 或 intensity 为 0，见
/// [`TouchSample::suspect`]）按下确认所需连续采样数。
/// Maicy 真机偶发幽灵点击，疑排线受压：这类干扰多为
/// 贴边、多点或无面积/强度的短促报点，4 采样（约
/// 12ms）内消失即丢弃；真手指贴边点按持续远超
/// 12ms，只晚约 8ms 发 Down，不误杀。正常样本仍
/// 2 采样确认，灵敏度不变。
pub const SUSPECT_CONFIRM_SAMPLES: u8 = 4;
/// 贴边判定边距（像素）：坐标距屏边 ≤ 此值算贴边。
/// 屏尺寸由调用方经 [`TouchSample`] 的 suspect 计算
/// 传入，本模块不写死分辨率。
pub const EDGE_MARGIN_PX: u16 = 3;

/// 带报告元数据的采样。ST77922 报告块每点带 area 与
/// intensity（firmware touch.rs），且可多点；旧板
/// AXS15231B 经 esp_lcd_touch 只有 strength、单点。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TouchSample {
    pub x: u16,
    pub y: u16,
    /// 报告强度（ST77922 intensity / AXS strength）。
    pub strength: u16,
    /// 接触面积（ST77922 area；无此字段的驱动填 1）。
    pub area: u8,
    /// 本次报告有效点数（>1 多点，排线受压常见）。
    pub points: u8,
}

impl TouchSample {
    /// 是否可疑（幽灵特征）：贴边、多点、或 area/
    /// intensity 为 0。只延长确认、不直接丢弃，
    /// 避免误杀真点按（阈值无真机分布数据，不硬砍）。
    pub fn suspect(&self, width: u16, height: u16) -> bool {
        self.points > 1
            || self.area == 0
            || self.strength == 0
            || self.x <= EDGE_MARGIN_PX
            || self.y <= EDGE_MARGIN_PX
            || self.x + EDGE_MARGIN_PX >= width
            || self.y + EDGE_MARGIN_PX >= height
    }
}
/// 抬起确认所需连续空读数。
pub const RELEASE_CONFIRM_SAMPLES: u8 = 3;
/// 抬起确认还须距最后报点至少这么久（毫秒），防止
/// 高频采样下 3 次空读只跨几毫秒就放行。
pub const RELEASE_CONFIRM_MS: u64 = 20;
/// 抬起确认后的点按冷却（毫秒），见模块头取值理由。
pub const TAP_COOLDOWN_MS: u64 = 50;
/// Move 事件最小位移（像素，单轴）：小于此的抖动
/// 不发 Move，免主循环被采样噪声刷屏。
pub const MOVE_THRESHOLD_PX: u16 = 4;
/// 坐标跳变阈值（像素，单轴）：超过视为另一根手指/
/// 幽灵点，不与当前按压合并。32px 约 5mm，正常点按
/// 接触中心漂移远小于此，按钮最小边长 48px 也不误伤。
pub const JUMP_THRESHOLD_PX: u16 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// 无按压，可接受新候选（冷却另由时间戳判定）。
    Idle,
    /// 已见报点、未达稳定确认；`samples` 为连续近点数。
    Candidate {
        x: u16,
        y: u16,
        samples: u8,
        required: u8,
    },
    /// 已分发（或被抑制）的按压进行中，等抬起确认。
    /// `dispatched` 区分正常分发与冷却/唤醒抑制，
    /// 仅用于诊断，行为一致：都不再分发。
    Pressed {
        x: u16,
        y: u16,
        /// 最近一次已发事件（Down/Move）的坐标，Move
        /// 位移以此为基准，避免逐采样累积噪声。
        emitted_x: u16,
        emitted_y: u16,
        down_at_ms: u64,
        last_seen_ms: u64,
        empty_streak: u8,
        /// 是否已发 Down（抑制段为 false，Move/Up 同样不发）。
        dispatched: bool,
        /// 跳变待确认点：快滑时采样稀疏（Down 高亮整屏
        /// 重绘阻塞主循环几十~几百毫秒），相邻采样可跳
        /// 超过 32px。旧逻辑把跳变点全吞、锚点不动，快滑
        /// 永远凑不出 Move（Maicy 真机：滑动做不到）。
        /// 现：跳变点先挂起，下一采样落在它附近即确认
        /// 是同一手指轨迹、接受并补发 Move；抬起确认时
        /// 仍挂着则 Up 坐标取它，语义层可由 Down 到 Up
        /// 位移判快甩。第二指孤立跳变后回原点则被清掉。
        pending_jump: Option<(u16, u16)>,
    },
}

/// 指针层事件。Down/Up 成对，Move 在其间（位移达
/// [`MOVE_THRESHOLD_PX`] 才发）。`at_ms` 为固件单调
/// 毫秒，长按判定 = 主循环 tick 时间 − Down 的 at_ms。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TouchEvent {
    Down {
        x: u16,
        y: u16,
        at_ms: u64,
    },
    Move {
        x: u16,
        y: u16,
        at_ms: u64,
    },
    Up {
        x: u16,
        y: u16,
        at_ms: u64,
        down_at_ms: u64,
    },
}

impl TouchEvent {
    pub fn x(self) -> u16 {
        match self {
            Self::Down { x, .. } | Self::Move { x, .. } | Self::Up { x, .. } => x,
        }
    }
    pub fn y(self) -> u16 {
        match self {
            Self::Down { y, .. } | Self::Move { y, .. } | Self::Up { y, .. } => y,
        }
    }
}

/// 点按去抖状态机。时间用固件单调毫秒（开机起算）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TapFilter {
    state: State,
    cooldown_until_ms: u64,
}

impl Default for TapFilter {
    fn default() -> Self {
        Self::new()
    }
}

impl TapFilter {
    pub fn new() -> Self {
        Self {
            state: State::Idle,
            cooldown_until_ms: 0,
        }
    }

    /// 是否空闲（无按压进行中）。固件用它决定 INT 边沿
    /// 无点时要不要打诊断日志——按压中的抖动空读不刷屏。
    pub fn is_idle(&self) -> bool {
        matches!(self.state, State::Idle)
    }

    /// 立即回到空闲并清冷却。仅供合成离散点按注入
    /// （QEMU 串口注入没有按住/抬起状态、逐个排队）
    /// 与模式切换，真机路径不要用——那会绕过去抖。
    pub fn reset(&mut self) {
        self.state = State::Idle;
        self.cooldown_until_ms = 0;
    }

    /// 把当前/即将到来的这段按压整段抑制到抬起确认
    /// 为止（熄屏唤醒点按只亮屏、不执行，不发任何
    /// 事件）。若当前空闲，下一个报点起进入抑制；
    /// 已在按压中则直接转抑制（已发 Down 的不追回，
    /// 调用方应在 Down 前调）。
    pub fn suppress_until_release(&mut self, now_ms: u64) {
        self.state = match self.state {
            State::Idle => State::Pressed {
                x: 0,
                y: 0,
                emitted_x: 0,
                emitted_y: 0,
                down_at_ms: now_ms,
                last_seen_ms: now_ms,
                empty_streak: 0,
                dispatched: false,
                pending_jump: None,
            },
            State::Candidate { x, y, .. } => State::Pressed {
                x,
                y,
                emitted_x: x,
                emitted_y: y,
                down_at_ms: now_ms,
                last_seen_ms: now_ms,
                empty_streak: 0,
                dispatched: false,
                pending_jump: None,
            },
            State::Pressed { .. } => self.state,
        };
    }

    fn pressed(x: u16, y: u16, now_ms: u64, dispatched: bool) -> State {
        State::Pressed {
            x,
            y,
            emitted_x: x,
            emitted_y: y,
            down_at_ms: now_ms,
            last_seen_ms: now_ms,
            empty_streak: 0,
            dispatched,
            pending_jump: None,
        }
    }

    /// 喂一个采样（`Some((x, y))` 有点 / `None` 空读）。
    /// 返回至多一个指针事件：稳定按下发 Down（一段
    /// 按压至多一次），按压中位移达阈值发 Move，抬起
    /// 确认发 Up（坐标为最后报点）。抑制段不发事件。
    pub fn feed(&mut self, now_ms: u64, sample: Option<(u16, u16)>) -> Option<TouchEvent> {
        self.feed_inner(now_ms, sample, false)
    }

    /// 带元数据喂采样：可疑样本（见 [`TouchSample::suspect`]）
    /// 需 [`SUSPECT_CONFIRM_SAMPLES`] 连续采样才发 Down。
    /// 已按下后的 Move/Up 不受影响（真滑动贴边不被抑制）。
    pub fn feed_sample(
        &mut self,
        now_ms: u64,
        sample: Option<TouchSample>,
        width: u16,
        height: u16,
    ) -> Option<TouchEvent> {
        let suspect = sample.is_some_and(|s| s.suspect(width, height));
        self.feed_inner(now_ms, sample.map(|s| (s.x, s.y)), suspect)
    }

    fn feed_inner(
        &mut self,
        now_ms: u64,
        sample: Option<(u16, u16)>,
        suspect: bool,
    ) -> Option<TouchEvent> {
        match (self.state, sample) {
            (State::Idle, None) => None,
            (State::Idle, Some((x, y))) => {
                if now_ms < self.cooldown_until_ms {
                    // 冷却内开始的按压：整段抑制，等抬起
                    // 确认后才恢复，不让它在冷却结束时
                    // 「补发」成一次点按。
                    self.state = Self::pressed(x, y, now_ms, false);
                    None
                } else if PRESS_CONFIRM_SAMPLES <= 1 {
                    self.state = Self::pressed(x, y, now_ms, true);
                    Some(TouchEvent::Down {
                        x,
                        y,
                        at_ms: now_ms,
                    })
                } else {
                    self.state = State::Candidate {
                        x,
                        y,
                        samples: 1,
                        required: if suspect {
                            SUSPECT_CONFIRM_SAMPLES
                        } else {
                            PRESS_CONFIRM_SAMPLES
                        },
                    };
                    None
                }
            }
            (State::Candidate { .. }, None) => {
                // 单采样后消失：幽灵点/未成形接触，丢弃。
                self.state = State::Idle;
                None
            }
            (
                State::Candidate {
                    x,
                    y,
                    samples,
                    required,
                },
                Some((sx, sy)),
            ) => {
                // 可疑特征中途出现（变多点/贴边）也延长确认。
                let required = if suspect {
                    required.max(SUSPECT_CONFIRM_SAMPLES)
                } else {
                    required
                };
                if jumped(x, y, sx, sy) {
                    // 跳变：旧候选作废，以新点重新计数。
                    self.state = State::Candidate {
                        x: sx,
                        y: sy,
                        samples: 1,
                        required: if suspect {
                            SUSPECT_CONFIRM_SAMPLES
                        } else {
                            PRESS_CONFIRM_SAMPLES
                        },
                    };
                    None
                } else if samples + 1 >= required {
                    self.state = Self::pressed(sx, sy, now_ms, true);
                    Some(TouchEvent::Down {
                        x: sx,
                        y: sy,
                        at_ms: now_ms,
                    })
                } else {
                    self.state = State::Candidate {
                        x: sx,
                        y: sy,
                        samples: samples + 1,
                        required,
                    };
                    None
                }
            }
            (
                State::Pressed {
                    x,
                    y,
                    emitted_x,
                    emitted_y,
                    down_at_ms,
                    dispatched,
                    pending_jump,
                    ..
                },
                Some((sx, sy)),
            ) => {
                // 跳变判定：与锚点跳变、但与挂起的跳变点
                // 相近 => 快滑轨迹确认，接受该点；与两者都
                // 跳变 => 挂起新跳变点等下一采样确认（第二
                // 指孤立点在此被下一原点采样清掉）。
                let confirmed_jump = jumped(x, y, sx, sy)
                    && pending_jump.is_some_and(|(jx, jy)| !jumped(jx, jy, sx, sy));
                if jumped(x, y, sx, sy) && !confirmed_jump {
                    self.state = State::Pressed {
                        x,
                        y,
                        emitted_x,
                        emitted_y,
                        down_at_ms,
                        last_seen_ms: now_ms,
                        empty_streak: 0,
                        dispatched,
                        pending_jump: Some((sx, sy)),
                    };
                    None
                } else {
                    let moved = x_move(emitted_x, emitted_y, sx, sy);
                    self.state = State::Pressed {
                        x: sx,
                        y: sy,
                        emitted_x: if moved { sx } else { emitted_x },
                        emitted_y: if moved { sy } else { emitted_y },
                        down_at_ms,
                        last_seen_ms: now_ms,
                        empty_streak: 0,
                        dispatched,
                        pending_jump: None,
                    };
                    if moved && dispatched {
                        Some(TouchEvent::Move {
                            x: sx,
                            y: sy,
                            at_ms: now_ms,
                        })
                    } else {
                        None
                    }
                }
            }
            (
                State::Pressed {
                    x,
                    y,
                    emitted_x,
                    emitted_y,
                    down_at_ms,
                    last_seen_ms,
                    empty_streak,
                    dispatched,
                    pending_jump,
                },
                None,
            ) => {
                let streak = empty_streak + 1;
                if streak >= RELEASE_CONFIRM_SAMPLES
                    && now_ms.saturating_sub(last_seen_ms) >= RELEASE_CONFIRM_MS
                {
                    self.state = State::Idle;
                    // 只有真发过 Down 的按压才进冷却；抑制段
                    // （唤醒/冷却内按压）抬起后不叠加冷却，
                    // 否则唤醒后还要等冷却才能点。
                    if dispatched {
                        self.cooldown_until_ms = now_ms + TAP_COOLDOWN_MS;
                        // 快甩末点挂起未确认就抬起：Up 取挂起
                        // 点，语义层凭 Down 到 Up 位移判滑动。
                        let (x, y) = pending_jump.unwrap_or((x, y));
                        Some(TouchEvent::Up {
                            x,
                            y,
                            at_ms: now_ms,
                            down_at_ms,
                        })
                    } else {
                        None
                    }
                } else {
                    self.state = State::Pressed {
                        x,
                        y,
                        emitted_x,
                        emitted_y,
                        down_at_ms,
                        last_seen_ms,
                        empty_streak: streak,
                        dispatched,
                        pending_jump,
                    };
                    None
                }
            }
        }
    }
}

/// 采样门控：独立采样线程 4ms 轮询触摸芯片，只把
/// 「有信息量」的采样入队给主循环。主循环渲染/flush
/// 阻塞 100ms+ 期间采样照常入队，短点按不丢（旧路径
/// 主循环亲自 poll，阻塞期间的整段点按直接消失，是
/// 「触摸不灵敏」的主因之一）；静止时不刷队列，主
/// 循环逐个消费不积压。
///
/// 入队规则：
/// - 状态变化（无点→有点、有点→无点）必入队；
/// - 按压中坐标移动 ≥2px 入队（Move 识别要轨迹）；
/// - 按下变化后的下一个采样立即入队：凑按下稳定
///   确认的第二采样，Down 在 +4ms 发出而非等 20ms
///   心跳（旧门控把 Down 拖慢 16ms，体感不灵敏）；
/// - 按压中静止每 20ms 心跳入队（长按计时要它）；
/// - 抬起后补空读：无点后 10ms、20ms 各入队一次，
///   凑齐抬起确认的 3 次空读 + 20ms 跨度；
/// - 长时间无点每 100ms 心跳（主循环 tick/长按判定
///   不靠它，但队列不空转、时间戳不断流）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SampleGate {
    last_pushed: Option<(u16, u16)>,
    last_push_ms: u64,
    /// 抬起后已补的空读次数（0..=2）。
    release_empties: u8,
    /// 按下变化后还需立即入队的采样数：凑按下稳定
    /// 确认（正常 2、可疑 4 采样，Down 不等 20ms 心跳）。
    confirm_pending: u8,
    started: bool,
}

impl Default for SampleGate {
    fn default() -> Self {
        Self::new()
    }
}

impl SampleGate {
    pub fn new() -> Self {
        Self {
            last_pushed: None,
            last_push_ms: 0,
            release_empties: 2,
            confirm_pending: 0,
            started: false,
        }
    }

    /// 该采样是否入队。入队时更新门控状态。
    pub fn should_push(&mut self, now_ms: u64, sample: Option<(u16, u16)>) -> bool {
        let push = if !self.started {
            true
        } else {
            match (self.last_pushed, sample) {
                (None, Some(_)) | (Some(_), None) => true,
                (Some((lx, ly)), Some((x, y))) => {
                    self.confirm_pending > 0
                        || x.abs_diff(lx) >= 2
                        || y.abs_diff(ly) >= 2
                        || now_ms.saturating_sub(self.last_push_ms) >= 20
                }
                (None, None) => {
                    (self.release_empties < 2 && now_ms.saturating_sub(self.last_push_ms) >= 10)
                        || now_ms.saturating_sub(self.last_push_ms) >= 100
                }
            }
        };
        if push {
            self.confirm_pending = if self.last_pushed.is_none() && sample.is_some() {
                SUSPECT_CONFIRM_SAMPLES - 1
            } else {
                self.confirm_pending.saturating_sub(1)
            };
            if self.last_pushed.is_some() && sample.is_none() {
                self.release_empties = 0;
            } else if sample.is_none() && self.release_empties < 2 {
                self.release_empties += 1;
            }
            self.last_pushed = sample;
            self.last_push_ms = now_ms;
            self.started = true;
        }
        push
    }
}

fn x_move(x: u16, y: u16, sx: u16, sy: u16) -> bool {
    x.abs_diff(sx) >= MOVE_THRESHOLD_PX || y.abs_diff(sy) >= MOVE_THRESHOLD_PX
}

fn jumped(x: u16, y: u16, sx: u16, sy: u16) -> bool {
    x.abs_diff(sx) > JUMP_THRESHOLD_PX || y.abs_diff(sy) > JUMP_THRESHOLD_PX
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::{vec, vec::Vec};

    /// 按 5ms 节拍喂序列，收集 Down 事件（点按次数）。
    fn run(samples: &[Option<(u16, u16)>]) -> Vec<(u64, u16, u16)> {
        let mut f = TapFilter::new();
        let mut out = Vec::new();
        for (i, s) in samples.iter().enumerate() {
            let now = i as u64 * 5;
            if let Some(TouchEvent::Down { x, y, .. }) = f.feed(now, *s) {
                out.push((now, x, y));
            }
        }
        out
    }

    fn run_events(samples: &[Option<(u16, u16)>]) -> Vec<TouchEvent> {
        let mut f = TapFilter::new();
        samples
            .iter()
            .enumerate()
            .filter_map(|(i, s)| f.feed(i as u64 * 5, *s))
            .collect()
    }

    const P: Option<(u16, u16)> = Some((100, 200));
    const N: Option<(u16, u16)> = None;

    #[test]
    fn clean_tap_dispatches_once() {
        // 按下 50ms、抬起干净：只分发一次。
        let mut seq = vec![P; 10];
        seq.extend([N; 20]);
        let out = run(&seq);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].1, out[0].2), (100, 200));
    }

    #[test]
    fn release_bounce_dispatches_once() {
        // 真机病灶序列：抬起瞬间空读 1~2 次又重报，
        // 反复两三次才真离开。旧逻辑每次重报都分发。
        let seq = [
            P, P, P, P, P, P, // 按下
            N, P, P, // 抖动空读 1 次后重报
            N, N, P, // 空读 2 次后重报
            N, P, // 再抖一次
            N, N, N, N, N, N, N, N, N, N, // 真抬起
        ];
        assert_eq!(run(&seq).len(), 1);
    }

    #[test]
    fn long_press_dispatches_once() {
        let mut seq = vec![P; 200]; // 按住 1 秒
        seq.extend([N; 20]);
        assert_eq!(run(&seq).len(), 1);
    }

    #[test]
    fn single_sample_ghost_discarded() {
        assert!(run(&[N, P, N, N, N]).is_empty());
    }

    #[test]
    fn jump_during_candidate_restarts() {
        // 幽灵点跳变后真点稳定：只分发真点一次。
        let seq = [Some((10, 10)), P, P, P, N, N, N, N, N, N, N];
        let out = run(&seq);
        assert_eq!(out.len(), 1);
        assert_eq!((out[0].1, out[0].2), (100, 200));
    }

    #[test]
    fn second_finger_jump_not_dispatched() {
        // 按压中第二指落在远处（报告换点）：不二次分发。
        let seq = [
            P,
            P,
            P,
            Some((280, 400)),
            Some((280, 400)),
            P,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        assert_eq!(run(&seq).len(), 1);
    }

    #[test]
    fn cooldown_suppresses_bounce_press() {
        // 抬起确认后 50ms 又来一段报点（尾巴重报成段）：
        // 整段抑制；冷却后真点按正常分发。
        let mut f = TapFilter::new();
        let mut events = 0;
        // t=0..45 按下，50 起空读，抬起确认约 t=70，
        // 冷却到约 120。t=90 的按压在冷却内。
        for t in (0..=45).step_by(5) {
            events += matches!(f.feed(t, P), Some(TouchEvent::Down { .. })) as u32;
        }
        for t in (50..=85).step_by(5) {
            events += matches!(f.feed(t, N), Some(TouchEvent::Down { .. })) as u32;
        }
        for t in (90..=135).step_by(5) {
            events += matches!(f.feed(t, P), Some(TouchEvent::Down { .. })) as u32;
        }
        for t in (140..=200).step_by(5) {
            events += matches!(f.feed(t, N), Some(TouchEvent::Down { .. })) as u32;
        }
        assert_eq!(events, 1);
        // 冷却已过（且抑制段已抬起确认）：新点按分发。
        assert!(f.feed(205, P).is_none());
        assert!(matches!(f.feed(210, P), Some(TouchEvent::Down { .. })));
    }

    #[test]
    fn deliberate_double_tap_both_dispatch() {
        // 刻意连点：按下 50ms、离开 200ms、再按下。
        let mut seq = vec![P; 10];
        seq.extend([N; 40]);
        seq.extend([P; 10]);
        seq.extend([N; 20]);
        assert_eq!(run(&seq).len(), 2);
    }

    #[test]
    fn suppress_until_release_swallows_wake_tap() {
        let mut f = TapFilter::new();
        f.suppress_until_release(0);
        let mut events = 0;
        for t in (0..=50).step_by(5) {
            events += matches!(f.feed(t, P), Some(TouchEvent::Down { .. })) as u32;
        }
        for t in (55..=150).step_by(5) {
            events += matches!(f.feed(t, N), Some(TouchEvent::Down { .. })) as u32;
        }
        assert_eq!(events, 0);
        // 抑制段不叠加冷却：抬起后立刻可点。
        assert!(f.is_idle());
        assert!(f.feed(155, P).is_none());
        assert!(matches!(f.feed(160, P), Some(TouchEvent::Down { .. })));
    }

    #[test]
    fn release_needs_time_not_just_samples() {
        // 高频空读：3 次空读只跨 3ms 不算抬起，
        // 其后重报仍是同一次按压。
        let mut f = TapFilter::new();
        assert!(f.feed(0, P).is_none());
        assert!(matches!(f.feed(5, P), Some(TouchEvent::Down { .. })));
        for t in [6, 7, 8] {
            assert!(f.feed(t, N).is_none());
        }
        assert!(!f.is_idle());
        assert!(f.feed(10, P).is_none()); // 重报不二次分发
        assert!(f.feed(20, N).is_none());
        assert!(f.feed(30, N).is_none());
        assert!(matches!(f.feed(40, N), Some(TouchEvent::Up { .. })));
        assert!(f.is_idle());
    }
    #[test]
    fn down_move_up_sequence() {
        // 按下→滑动 20px→抬起：Down/Move/Up 各一，
        // Up 带 down_at_ms 供长按/时长判定。
        let seq = [
            P,
            P,
            Some((103, 200)),
            Some((120, 200)),
            Some((120, 200)),
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        let ev = run_events(&seq);
        assert_eq!(ev.len(), 3, "{ev:?}");
        assert!(matches!(ev[0], TouchEvent::Down { x: 100, y: 200, .. }));
        assert!(matches!(ev[1], TouchEvent::Move { x: 120, .. }));
        match ev[2] {
            TouchEvent::Up {
                x,
                down_at_ms,
                at_ms,
                ..
            } => {
                assert_eq!(x, 120);
                assert!(at_ms > down_at_ms);
            }
            other => panic!("expected Up, got {other:?}"),
        }
    }

    #[test]
    fn small_jitter_no_move() {
        // 2px 抖动不发 Move，只有 Down/Up。
        let seq = [
            P,
            P,
            Some((102, 201)),
            Some((101, 200)),
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        let ev = run_events(&seq);
        assert_eq!(ev.len(), 2, "{ev:?}");
        assert!(matches!(ev[0], TouchEvent::Down { .. }));
        assert!(matches!(ev[1], TouchEvent::Up { .. }));
    }

    #[test]
    fn suppressed_press_emits_no_events() {
        // 冷却内按压：Down/Move/Up 全不发。
        let mut seq = vec![P; 10];
        seq.extend([N; 8]); // 抬起确认+进冷却（50ms）
        seq.extend([Some((100, 200)), Some((130, 200)), Some((160, 200))]);
        seq.extend([N; 20]);
        let ev = run_events(&seq);
        let downs = ev
            .iter()
            .filter(|e| matches!(e, TouchEvent::Down { .. }))
            .count();
        let ups = ev
            .iter()
            .filter(|e| matches!(e, TouchEvent::Up { .. }))
            .count();
        assert_eq!((downs, ups), (1, 1), "{ev:?}");
    }
    #[test]
    fn fast_swipe_sparse_samples_emit_move() {
        // 快滑复现（Maicy 真机滑动做不到）：Down 后整屏
        // 重绘阻塞采样，下一样本已跳 80px。旧逻辑跳变
        // 全吞、无 Move；现挂起+下一近点确认补发 Move。
        let seq = [
            Some((240, 240)),
            Some((240, 240)), // Down
            Some((160, 240)), // 跳变 80px：挂起
            Some((140, 240)), // 近挂起点：确认，Move
            Some((120, 240)),
            N,
            N,
            N,
            N,
            N,
            N,
            N,
            N,
        ];
        let ev = run_events(&seq);
        assert!(matches!(ev[0], TouchEvent::Down { x: 240, .. }), "{ev:?}");
        assert!(
            ev.iter()
                .any(|e| matches!(e, TouchEvent::Move { x: 140, .. })),
            "{ev:?}"
        );
        assert!(
            matches!(ev.last(), Some(TouchEvent::Up { x: 120, .. })),
            "{ev:?}"
        );
    }

    #[test]
    fn fast_flick_up_carries_final_point() {
        // 快甩：Down 后只采到一个远点就抬起，Up 坐标
        // 取挂起点，语义层可判滑动而非点按。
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
        ];
        let ev = run_events(&seq);
        assert!(
            matches!(ev.last(), Some(TouchEvent::Up { x: 150, .. })),
            "{ev:?}"
        );
    }

    #[test]
    fn slow_swipe_emits_moves() {
        // 慢滑：每采样移 10px，Move 连续产生。
        let mut seq = vec![Some((240, 240)), Some((240, 240))];
        for x in (160..=230).rev().step_by(10) {
            seq.push(Some((x, 240)));
        }
        seq.extend([N; 8]);
        let ev = run_events(&seq);
        let moves = ev
            .iter()
            .filter(|e| matches!(e, TouchEvent::Move { .. }))
            .count();
        assert!(moves >= 3, "{ev:?}");
    }
    #[test]
    fn fast_double_tap_both_dispatch() {
        // 快速连点：按下 40ms、离开 90ms、再按下。
        // 旧 150ms 冷却下第二次整段被抑制（不灵敏）。
        let mut seq = vec![P; 8];
        seq.extend([N; 18]);
        seq.extend([P; 8]);
        seq.extend([N; 20]);
        assert_eq!(run(&seq).len(), 2);
    }

    #[test]
    fn sample_gate_pushes_transitions_not_idle_stream() {
        let mut g = SampleGate::new();
        // 空闲：首采样入队，其后 100ms 心跳才入队。
        assert!(g.should_push(0, N));
        assert!(!g.should_push(4, N));
        assert!(!g.should_push(50, N));
        assert!(g.should_push(100, N));
        // 按下变化必入队；下一采样立即入队凑稳定确认
        // （Down +4ms 发出）；其后静止 20ms 心跳；移动入队。
        assert!(g.should_push(104, P));
        assert!(g.should_push(108, P));
        // 可疑确认要 4 采样：其后两采样也立即入队。
        assert!(g.should_push(112, P));
        assert!(g.should_push(116, P));
        assert!(!g.should_push(120, P));
        assert!(g.should_push(136, P));
        assert!(g.should_push(136, Some((110, 200))));
        // 抬起入队 + 10/20ms 补两次空读凑抬起确认。
        assert!(g.should_push(132, N));
        assert!(!g.should_push(136, N));
        assert!(g.should_push(142, N));
        assert!(g.should_push(152, N));
        assert!(!g.should_push(156, N));
    }

    fn suspect_sample(x: u16, y: u16) -> TouchSample {
        TouchSample {
            x,
            y,
            strength: 10,
            area: 5,
            points: 1,
        }
    }

    #[test]
    fn edge_ghost_burst_discarded_real_edge_tap_passes() {
        // 贴边 2 采样幽灵尖峰：不发 Down。
        let mut f = TapFilter::new();
        for t in [0, 4] {
            assert!(f
                .feed_sample(t, Some(suspect_sample(0, 240)), 320, 480)
                .is_none());
        }
        assert!(f.feed_sample(8, None, 320, 480).is_none());
        assert!(f.is_idle());
        // 真贴边点按持续 4 采样：Down 正常发出。
        let mut downs = 0;
        for t in [100, 104, 108, 112] {
            downs += matches!(
                f.feed_sample(t, Some(suspect_sample(1, 240)), 320, 480),
                Some(TouchEvent::Down { .. })
            ) as u32;
        }
        assert_eq!(downs, 1);
    }

    #[test]
    fn multipoint_and_zero_area_need_longer_confirm() {
        for s in [
            TouchSample {
                points: 2,
                ..suspect_sample(100, 200)
            },
            TouchSample {
                area: 0,
                ..suspect_sample(100, 200)
            },
            TouchSample {
                strength: 0,
                ..suspect_sample(100, 200)
            },
        ] {
            let mut f = TapFilter::new();
            assert!(f.feed_sample(0, Some(s), 320, 480).is_none());
            assert!(f.feed_sample(4, Some(s), 320, 480).is_none(), "{s:?}");
            assert!(f.feed_sample(8, Some(s), 320, 480).is_none(), "{s:?}");
            assert!(matches!(
                f.feed_sample(12, Some(s), 320, 480),
                Some(TouchEvent::Down { .. })
            ));
        }
        // 正常样本仍 2 采样 Down，不加延迟。
        let mut f = TapFilter::new();
        assert!(f
            .feed_sample(0, Some(suspect_sample(100, 200)), 320, 480)
            .is_none());
        assert!(matches!(
            f.feed_sample(4, Some(suspect_sample(100, 200)), 320, 480),
            Some(TouchEvent::Down { .. })
        ));
    }

    #[test]
    fn sample_gate_short_tap_survives() {
        // 渲染阻塞期间的短点按（40ms）：采样门控产出的
        // 序列喂 TapFilter 仍出一次 Down+Up，不丢失。
        let mut g = SampleGate::new();
        let mut f = TapFilter::new();
        let mut downs = 0;
        let mut ups = 0;
        for t in (0..=200).step_by(4) {
            let sample = if (40..80).contains(&t) { P } else { N };
            if g.should_push(t, sample) {
                match f.feed(t, sample) {
                    Some(TouchEvent::Down { .. }) => downs += 1,
                    Some(TouchEvent::Up { .. }) => ups += 1,
                    _ => {}
                }
            }
        }
        assert_eq!((downs, ups), (1, 1));
    }
}
