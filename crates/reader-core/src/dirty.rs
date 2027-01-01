//! 脏矩形（局部刷新）纯逻辑：ST77922 窗口刷新用（docs/st77922-port.md）。
//!
//! 旧板 AXS15231B QSPI 的 draw_bitmap 不发 RASET、只能整宽条带；
//! ST77922 的 draw_bitmap 发 CASET/RASET 真窗口，约束只有一条：
//! x_start 与 x_end（exclusive）都必须 4 像素对齐（乐鑫
//! esp_lcd_st77922 README Notes）。本模块负责：
//! - [`Rect::align_x4`]：窗口 x 起止向外扩到 4 对齐；
//! - [`DirtyTracker`]：脏区收集、重叠/相邻合并、超限塌缩；
//! - [`diff_rects`]：前后帧逐行比对算脏区（顶栏电量、横幅、
//!   按键反馈这类小变化只刷变化区，整页翻页自然塌缩为近整帧）。
//!
//! 纯逻辑、无硬件依赖，host 单测覆盖；firmware display 模块
//! 拿这里的矩形做窗口 draw_bitmap 推送。

/// 最大同时保留的脏矩形数。超过就塌缩成一个包围盒——
/// 窗口推送每块有 CASET/RASET/RAMWR 命令开销，块太多不划算。
pub const MAX_DIRTY_RECTS: usize = 8;

/// 脏区面积占全屏比例超过此值（百分比）时直接整帧刷新：
/// 窗口打包拷贝 + 命令开销抵消省下的传输。
pub const FULL_FRAME_AREA_PERCENT: u32 = 60;

/// 矩形，x/y 为左上角，w/h 为宽高（x_end/y_end exclusive）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    pub const fn new(x: u16, y: u16, w: u16, h: u16) -> Self {
        Self { x, y, w, h }
    }

    pub const fn x_end(&self) -> u16 {
        self.x.saturating_add(self.w)
    }

    pub const fn y_end(&self) -> u16 {
        self.y.saturating_add(self.h)
    }

    pub const fn area(&self) -> u32 {
        self.w as u32 * self.h as u32
    }

    pub const fn is_empty(&self) -> bool {
        self.w == 0 || self.h == 0
    }

    /// 裁剪到屏幕内；完全在屏外返回 None。
    pub fn clamp_to(&self, screen_w: u16, screen_h: u16) -> Option<Self> {
        let x = self.x.min(screen_w);
        let y = self.y.min(screen_h);
        let x_end = self.x_end().min(screen_w);
        let y_end = self.y_end().min(screen_h);
        if x_end <= x || y_end <= y {
            None
        } else {
            Some(Self::new(x, y, x_end - x, y_end - y))
        }
    }

    /// x 起止向外扩到 4 像素对齐（ST77922 CASET 约束），
    /// 再裁剪到屏幕内。屏幕宽本身是 4 的倍数（320）时
    /// 右边缘扩出部分被裁回，x_end 仍 4 对齐。
    pub fn align_x4(&self, screen_w: u16, screen_h: u16) -> Option<Self> {
        let x = self.x & !3;
        let x_end = self.x_end().saturating_add(3) & !3;
        Self::new(x, self.y, x_end.saturating_sub(x), self.h).clamp_to(screen_w, screen_h)
    }

    /// 两矩形包围盒。
    pub fn union(&self, other: &Self) -> Self {
        let x = self.x.min(other.x);
        let y = self.y.min(other.y);
        let x_end = self.x_end().max(other.x_end());
        let y_end = self.y_end().max(other.y_end());
        Self::new(x, y, x_end - x, y_end - y)
    }

    /// 重叠或贴边（合并后不引入额外像素或只引入极少）。
    pub fn touches(&self, other: &Self) -> bool {
        self.x <= other.x_end()
            && other.x <= self.x_end()
            && self.y <= other.y_end()
            && other.y <= self.y_end()
    }
}

/// 脏区收集器：push 时与已有重叠/贴边矩形反复合并；
/// 槽位满时全部塌缩为一个包围盒。
#[derive(Debug, Clone)]
pub struct DirtyTracker {
    rects: [Option<Rect>; MAX_DIRTY_RECTS],
    len: usize,
}

impl Default for DirtyTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl DirtyTracker {
    pub const fn new() -> Self {
        Self {
            rects: [None; MAX_DIRTY_RECTS],
            len: 0,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn clear(&mut self) {
        self.rects = [None; MAX_DIRTY_RECTS];
        self.len = 0;
    }

    /// 已收集矩形（已合并、互不贴边）。
    pub fn rects(&self) -> impl Iterator<Item = Rect> + '_ {
        self.rects[..self.len].iter().filter_map(|r| *r)
    }

    pub fn total_area(&self) -> u32 {
        self.rects().map(|r| r.area()).sum()
    }

    /// 脏区是否大到不值得窗口推送、应整帧刷新。
    pub fn should_full_frame(&self, screen_w: u16, screen_h: u16) -> bool {
        let screen_area = screen_w as u32 * screen_h as u32;
        screen_area > 0 && self.total_area() * 100 >= screen_area * FULL_FRAME_AREA_PERCENT
    }

    pub fn push(&mut self, rect: Rect) {
        if rect.is_empty() {
            return;
        }
        let mut merged = rect;
        // 与已有贴边矩形反复合并（合并后可能又贴上新的）。
        loop {
            let mut hit = None;
            for (i, slot) in self.rects[..self.len].iter().enumerate() {
                if let Some(r) = slot {
                    if merged.touches(r) {
                        hit = Some(i);
                        merged = merged.union(r);
                        break;
                    }
                }
            }
            match hit {
                Some(i) => {
                    // 摘掉被合并的槽位（尾部补位）。
                    self.len -= 1;
                    self.rects[i] = self.rects[self.len];
                    self.rects[self.len] = None;
                }
                None => break,
            }
        }
        if self.len < MAX_DIRTY_RECTS {
            self.rects[self.len] = Some(merged);
            self.len += 1;
        } else {
            // 槽位满：全部塌缩为一个包围盒。
            let mut all = merged;
            for r in self.rects() {
                all = all.union(&r);
            }
            self.clear();
            self.rects[0] = Some(all);
            self.len = 1;
        }
    }
}

/// 前后帧逐行比对算脏区：每行找变化像素的 min/max x，
/// 相邻行 x 范围贴边则并成一块（经 DirtyTracker 合并）。
/// prev/curr 长度须为 screen_w*screen_h，不符返回空
/// （调用方据此走整帧，见 firmware display）。
/// 返回矩形已做 x 4 对齐，可直接窗口推送。
pub fn diff_rects(prev: &[u16], curr: &[u16], screen_w: u16, screen_h: u16) -> DirtyTracker {
    let mut tracker = DirtyTracker::new();
    let w = screen_w as usize;
    if prev.len() != w * screen_h as usize || curr.len() != prev.len() {
        return tracker;
    }
    for y in 0..screen_h {
        let row = y as usize * w;
        // 整行相等走 slice memcmp 快路径，矩形结果严格不变。
        if prev[row..row + w] == curr[row..row + w] {
            continue;
        }
        let mut min_x: Option<u16> = None;
        let mut max_x: u16 = 0;
        for x in 0..screen_w {
            if prev[row + x as usize] != curr[row + x as usize] {
                if min_x.is_none() {
                    min_x = Some(x);
                }
                max_x = x;
            }
        }
        if let Some(min_x) = min_x {
            let rect = Rect::new(min_x, y, max_x - min_x + 1, 1);
            if let Some(aligned) = rect.align_x4(screen_w, screen_h) {
                tracker.push(aligned);
            }
        }
        // 脏区已达整帧阈值：调用方只看 should_full_frame
        // 走整帧，剩余行不用再扫（整页变化省大半 diff）。
        if tracker.should_full_frame(screen_w, screen_h) {
            return tracker;
        }
    }
    tracker
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn align_x4_expands_outward() {
        // x=5..13 → 4..16
        let r = Rect::new(5, 10, 8, 4).align_x4(320, 480).unwrap();
        assert_eq!(r, Rect::new(4, 10, 12, 4));
        // 已对齐不变
        let r = Rect::new(8, 0, 16, 1).align_x4(320, 480).unwrap();
        assert_eq!(r, Rect::new(8, 0, 16, 1));
        // 右边缘裁回 320（仍 4 对齐）
        let r = Rect::new(317, 0, 3, 1).align_x4(320, 480).unwrap();
        assert_eq!(r, Rect::new(316, 0, 4, 1));
        // 屏外为空
        assert!(Rect::new(400, 0, 4, 4).align_x4(320, 480).is_none());
    }

    #[test]
    fn tracker_merges_touching_and_keeps_separate() {
        let mut t = DirtyTracker::new();
        t.push(Rect::new(0, 0, 100, 20)); // 顶栏
        t.push(Rect::new(100, 0, 50, 20)); // 贴边 → 合并
        assert_eq!(t.len(), 1);
        assert_eq!(t.rects().next().unwrap(), Rect::new(0, 0, 150, 20));
        t.push(Rect::new(0, 400, 320, 40)); // 底栏，分离
        assert_eq!(t.len(), 2);
        assert_eq!(t.total_area(), 150 * 20 + 320 * 40);
    }

    #[test]
    fn tracker_collapses_when_full() {
        let mut t = DirtyTracker::new();
        for i in 0..(MAX_DIRTY_RECTS as u16 + 1) {
            // 互不贴边的散点行
            t.push(Rect::new(0, i * 40, 4, 4));
        }
        assert_eq!(t.len(), 1);
        let r = t.rects().next().unwrap();
        assert_eq!(r.y, 0);
        assert_eq!(r.y_end(), MAX_DIRTY_RECTS as u16 * 40 + 4);
    }

    #[test]
    fn diff_finds_small_change() {
        let (w, h) = (320u16, 480u16);
        let prev = alloc::vec![0u16; w as usize * h as usize];
        let mut curr = prev.clone();
        // 顶栏电量区一小块变化 x=281..300, y=8..20
        for y in 8..20usize {
            for x in 281..300usize {
                curr[y * w as usize + x] = 1;
            }
        }
        let t = diff_rects(&prev, &curr, w, h);
        assert_eq!(t.len(), 1);
        let r = t.rects().next().unwrap();
        // x 4 对齐：280..300
        assert_eq!(r, Rect::new(280, 8, 20, 12));
        assert!(!t.should_full_frame(w, h));
    }

    #[test]
    fn diff_identical_frames_is_empty() {
        let frame = alloc::vec![7u16; 320 * 480];
        assert!(diff_rects(&frame, &frame, 320, 480).is_empty());
    }

    #[test]
    fn diff_full_change_should_full_frame() {
        let prev = alloc::vec![0u16; 320 * 480];
        let curr = alloc::vec![1u16; 320 * 480];
        let t = diff_rects(&prev, &curr, 320, 480);
        assert!(t.should_full_frame(320, 480));
    }

    #[test]
    fn diff_length_mismatch_is_empty() {
        assert!(diff_rects(&[0; 4], &[0; 4], 320, 480).is_empty());
    }
}
