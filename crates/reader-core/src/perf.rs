//! 性能 overlay 纯逻辑：FPS（近 1 秒实际渲染帧数）与
//! CPU 占用（主循环忙闲比）。
//!
//! 口径说明（屏上数字别冒充全系统）：
//! - FPS：`note_frame` 在每次 render+flush 真正上屏后调用，
//!   统计最近 1000ms 窗口内的帧数。静态屏签名门控跳过
//!   渲染时不计帧，FPS 自然趋近 0——这正是真值（没在画）。
//! - CPU%：主循环每圈把「干活耗时」与「节拍 sleep 耗时」
//!   喂进来，占用 = 忙 / (忙+闲)。不含 Wi-Fi/系统任务，
//!   是主循环忙闲比估算（sdkconfig 未开 run-time stats，
//!   uxTaskGetSystemState 拿不到全任务统计，不冒充）。
//!
//! 采样节流：`tick` 每圈调用，满 500ms 才产出一个样本，
//! 固件据此只推右下角小窗口，不整屏重绘。

/// FPS 滑动窗口（ms）。
pub const FPS_WINDOW_MS: u64 = 1000;
/// 样本产出间隔（ms）：overlay 刷新节流。
pub const PERF_SAMPLE_MS: u64 = 500;
/// 帧时间戳环容量：60fps 下 1 秒 60 帧，64 够用；
/// 超出时最旧被覆盖，FPS 封顶显示约 64。
const FRAME_RING: usize = 64;

/// 一次采样结果（屏上显示值）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PerfSample {
    /// 近 1 秒渲染帧数。
    pub fps: u32,
    /// 主循环忙闲比百分比 0..=100。
    pub cpu_percent: u32,
}

#[derive(Debug, Clone)]
pub struct PerfMeter {
    frames: [u64; FRAME_RING],
    frame_head: usize,
    frame_count: usize,
    busy_ms: u64,
    idle_ms: u64,
    last_sample_ms: u64,
}

impl Default for PerfMeter {
    fn default() -> Self {
        Self::new(0)
    }
}

impl PerfMeter {
    pub fn new(now_ms: u64) -> Self {
        Self {
            frames: [0; FRAME_RING],
            frame_head: 0,
            frame_count: 0,
            busy_ms: 0,
            idle_ms: 0,
            last_sample_ms: now_ms,
        }
    }

    /// 一帧真正渲染+flush 上屏后调用。
    pub fn note_frame(&mut self, now_ms: u64) {
        self.frames[self.frame_head] = now_ms;
        self.frame_head = (self.frame_head + 1) % FRAME_RING;
        self.frame_count = (self.frame_count + 1).min(FRAME_RING);
    }

    /// 近 FPS_WINDOW_MS 内的帧数。
    pub fn fps(&self, now_ms: u64) -> u32 {
        (0..self.frame_count)
            .filter(|&i| {
                let idx = (self.frame_head + FRAME_RING - 1 - i) % FRAME_RING;
                let t = self.frames[idx];
                t <= now_ms && t + FPS_WINDOW_MS > now_ms
            })
            .count() as u32
    }

    /// 主循环每圈调用：累积本圈忙/闲耗时，满采样间隔
    /// 产出样本并清零忙闲累计（FPS 用滑动窗口不清）。
    pub fn tick(&mut self, now_ms: u64, busy_ms: u64, idle_ms: u64) -> Option<PerfSample> {
        self.busy_ms += busy_ms;
        self.idle_ms += idle_ms;
        if now_ms.saturating_sub(self.last_sample_ms) < PERF_SAMPLE_MS {
            return None;
        }
        let total = self.busy_ms + self.idle_ms;
        let cpu_percent = (self.busy_ms * 100)
            .checked_div(total)
            .unwrap_or(0)
            .min(100) as u32;
        self.busy_ms = 0;
        self.idle_ms = 0;
        self.last_sample_ms = now_ms;
        Some(PerfSample {
            fps: self.fps(now_ms),
            cpu_percent,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fps_counts_last_second_only() {
        let mut m = PerfMeter::new(0);
        for t in [0, 100, 200, 900] {
            m.note_frame(t);
        }
        assert_eq!(m.fps(900), 4);
        // 1101ms 时 cutoff=101，t=0/100 已出窗，剩 200/900。
        assert_eq!(m.fps(1101), 2);
        assert_eq!(m.fps(2000), 0);
    }

    #[test]
    fn tick_throttles_to_sample_interval() {
        let mut m = PerfMeter::new(0);
        assert_eq!(m.tick(100, 10, 10), None);
        assert_eq!(m.tick(499, 10, 10), None);
        let s = m.tick(500, 10, 10).expect("sample at 500ms");
        assert_eq!(s.cpu_percent, 50);
        // 清零后下一窗重新累计。
        assert_eq!(m.tick(900, 0, 100), None);
        let s = m.tick(1000, 0, 0).expect("sample");
        assert_eq!(s.cpu_percent, 0);
    }

    #[test]
    fn cpu_percent_busy_ratio() {
        let mut m = PerfMeter::new(0);
        m.note_frame(500);
        let s = m.tick(500, 450, 50).expect("sample");
        assert_eq!(s.cpu_percent, 90);
        assert_eq!(s.fps, 1);
    }
}
