//! 非阅读屏重绘签名门控：内容没变就不整屏重绘。
//!
//! 背景：固件事件循环每 500ms 无条件重绘一次非阅读屏
//! （扫描已用秒数/连接状态/锁屏冷却倒计时靠它刷新），静态屏
//! 因此每秒两次整帧 fill（320×480×2B = 307,200B 写 PSRAM），
//! 新板还要跑一遍脏区 diff（读两帧 614,400B），旧板还要把
//! 整帧经 QSPI 推一遍（40MHz 四线约 15.4ms/帧）。画面一个
//! 像素没变，这些流量纯属浪费电。
//!
//! 做法：渲染前先把「这一帧所有可见内容的决定因素」喂给
//! [`SignatureBuilder`] 算 128 位签名，与上次成功刷上屏的
//! 签名比对；相同就跳过渲染+flush，不同才画。签名只在
//! flush 成功后由 [`RedrawGate::mark_drawn`] 记录——flush
//! 失败不记录，下一周期必然重试，不会把失败帧当成已上屏。
//! 任何绕过门控的直接绘制（阅读页、PIN 抖动帧、阻塞进度
//! 帧）必须 [`RedrawGate::invalidate`]，否则回到非阅读屏时
//! 可能与旧签名撞上而漏刷（固件 display 层在每个 render_*
//! 入口统一 invalidate，见 firmware/src/display.rs）。
//!
//! 签名口径（漏刷与多刷的取舍）：
//! - 宁可多刷不可漏刷：不可见字段混进签名只是偶尔多画一帧，
//!   可见字段漏掉就是画面停在旧状态。故各屏签名按渲染函数
//!   的全部入参 + display 层状态（主题/电量/字库档位）逐项
//!   喂入，审计表见 docs/perf-bench.md。
//! - 时间类字段按**显示粒度**喂入：锁屏冷却喂剩余整秒、
//!   Wi-Fi 扫描喂已用整秒，与画面上的数字同粒度。500ms
//!   检查节拍不变，数字变化的那一拍签名必然变化、照常
//!   重绘，可见时序与无条件重绘逐拍一致；数字没变的那一
//!   拍画面本来就逐像素相同，跳过不可见。
//! - 密码类字段只喂可见投影：掩码未显示时只喂字符数
//!   （圆点个数），不把密码明文喂进签名（签名虽只在内存
//!   里比对、不落盘不打日志，仍按最小暴露口径）。
//!
//! 哈希是自写双路 FNV（128 位，两路不同初值/顺序），无
//! 外部代码。碰撞概率对本用途可忽略：签名只与上一帧比对，
//! 撞上需 2^-128 量级巧合，且下一状态变化即自愈。

use crate::keyboard::{KeyboardPage, ShiftState, TextInput};
use crate::pinyin::PinyinIme;
use crate::wifi::{WifiFlow, WifiState};

/// 一帧可见内容的 128 位签名（双路 64 位哈希）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameSignature {
    lanes: [u64; 2],
}

/// 签名构建器：按字段逐项喂入，字段间有类型字节+长度
/// 分帧，`"ab"+"c"` 与 `"a"+"bc"`、 `None` 与 `Some("")`、
/// `true` 与 `1` 都不会撞签名。
#[derive(Debug, Clone)]
pub struct SignatureBuilder {
    /// FNV-1a 路。
    a: u64,
    /// FNV-1 路（不同初值，先乘后异或）。
    b: u64,
}

const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

impl Default for SignatureBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl SignatureBuilder {
    pub fn new() -> Self {
        Self {
            a: 0xcbf2_9ce4_8422_2325,
            b: 0x9e37_79b9_7f4a_7c15,
        }
    }

    fn mix_byte(&mut self, byte: u8) {
        self.a = (self.a ^ u64::from(byte)).wrapping_mul(FNV_PRIME);
        self.b = self.b.wrapping_mul(FNV_PRIME) ^ u64::from(byte);
    }

    fn mix_bytes(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.mix_byte(byte);
        }
    }

    fn mix_u64_raw(&mut self, value: u64) {
        self.mix_bytes(&value.to_le_bytes());
    }

    /// 域分隔标签：区分屏/分支/字段组，防跨屏同字段串位。
    pub fn tag(&mut self, tag: &str) {
        self.mix_byte(b't');
        self.mix_u64_raw(tag.len() as u64);
        self.mix_bytes(tag.as_bytes());
    }

    pub fn write_bool(&mut self, value: bool) {
        self.mix_byte(b'b');
        self.mix_byte(u8::from(value));
    }

    pub fn write_u64(&mut self, value: u64) {
        self.mix_byte(b'u');
        self.mix_u64_raw(value);
    }

    pub fn write_usize(&mut self, value: usize) {
        self.write_u64(value as u64);
    }

    pub fn write_i64(&mut self, value: i64) {
        self.mix_byte(b'i');
        self.mix_u64_raw(value as u64);
    }

    pub fn write_char(&mut self, value: char) {
        self.mix_byte(b'c');
        self.mix_u64_raw(u64::from(value as u32));
    }

    pub fn write_str(&mut self, value: &str) {
        self.mix_byte(b's');
        self.mix_u64_raw(value.len() as u64);
        self.mix_bytes(value.as_bytes());
    }

    pub fn write_opt_str(&mut self, value: Option<&str>) {
        self.mix_byte(b'o');
        match value {
            None => self.mix_byte(0),
            Some(text) => {
                self.mix_byte(1);
                self.write_str(text);
            }
        }
    }

    pub fn write_opt_u64(&mut self, value: Option<u64>) {
        self.mix_byte(b'O');
        match value {
            None => self.mix_byte(0),
            Some(number) => {
                self.mix_byte(1);
                self.write_u64(number);
            }
        }
    }

    /// 英文键盘输入的可见投影：输入框文本（掩码未显示时
    /// 只有圆点个数）、键盘页、Shift 态、掩码/显示开关、
    /// 计数上限（`n / max` 标签）。`allow_empty` 不可见，
    /// 不喂。
    pub fn write_text_input_visible(&mut self, input: &TextInput) {
        self.tag("text-input");
        if input.masked() && !input.reveal() {
            self.tag("masked");
            self.write_usize(input.len_chars());
        } else {
            self.write_str(input.text());
        }
        self.write_u64(match input.page() {
            KeyboardPage::Letters => 0,
            KeyboardPage::Symbols => 1,
            KeyboardPage::MoreSymbols => 2,
        });
        self.write_u64(match input.shift() {
            ShiftState::Off => 0,
            ShiftState::Once => 1,
            ShiftState::Locked => 2,
        });
        self.write_bool(input.masked());
        self.write_bool(input.reveal());
        self.write_usize(input.config().max_chars);
    }

    /// 拼音输入法的可见投影：缓冲拼音、当前页候选字、
    /// 上/下页是否可用（候选栏按钮明暗）。候选的读音
    /// （syllable）不上屏，不喂。
    pub fn write_pinyin_ime_visible(&mut self, ime: &PinyinIme) {
        self.tag("pinyin-ime");
        self.write_str(ime.input());
        self.write_usize(ime.candidates().len());
        for candidate in ime.candidates() {
            self.write_char(candidate.ch);
        }
        self.write_bool(ime.has_prev_page());
        self.write_bool(ime.has_next_page());
    }

    /// Wi-Fi 流程的可见投影：状态、网络列表（上限 20 条，
    /// 全喂不只可见窗，免得滚动窗外变化与窗内变化串位）、
    /// 滚动偏移、选中/已连接/已保存 SSID、失败原因、提示
    /// 行、扫描上限与已用整秒、射频开关、密码键盘。
    /// 已保存/待连接的密码明文不上屏，不喂。
    pub fn write_wifi_flow_visible(&mut self, flow: &WifiFlow) {
        self.tag("wifi-flow");
        self.write_u64(match flow.state() {
            WifiState::Idle => 0,
            WifiState::Scanning => 1,
            WifiState::EnteringPassword => 2,
            WifiState::Connecting => 3,
            WifiState::Connected => 4,
            WifiState::Failed => 5,
        });
        self.write_usize(flow.networks().len());
        for network in flow.networks() {
            self.write_str(&network.ssid);
            self.write_i64(i64::from(network.rssi_dbm));
            self.write_str(network.security.label());
            self.write_u64(u64::from(network.channel));
        }
        self.write_usize(flow.scroll_offset());
        self.write_opt_str(flow.selected_ssid());
        self.write_opt_str(flow.connected_ssid());
        self.write_opt_str(flow.saved_ssid());
        self.write_opt_str(flow.fail_reason().map(|reason| reason.message()));
        self.write_opt_str(flow.notice());
        self.write_u64(u64::from(flow.scan_timeout_secs()));
        // 扫描按钮显示「已用 x / 上限 y 秒」，按整秒喂：
        // 秒内变化画面逐像素相同，跳过不可见。
        self.write_u64(u64::from(flow.scan_elapsed_ms() / 1000));
        self.write_bool(flow.radio_on());
        match flow.keyboard() {
            None => self.write_bool(false),
            Some(keyboard) => {
                self.write_bool(true);
                self.write_text_input_visible(keyboard);
            }
        }
    }

    pub fn finish(self) -> FrameSignature {
        FrameSignature {
            lanes: [self.a, self.b],
        }
    }
}

/// 重绘门控状态：记住上次成功刷上屏的签名。
///
/// 用法（两段式，flush 失败不许记账）：
/// `if gate.should_draw(sig) { render(); flush()?; gate.mark_drawn(sig); }`
#[derive(Debug, Clone, Default)]
pub struct RedrawGate {
    last_drawn: Option<FrameSignature>,
    drawn: u64,
    skipped: u64,
}

impl RedrawGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// 本帧是否需要重绘：无已上屏基线、或签名与基线不同。
    /// 返回 `false` 时记一次跳过（基准/日志计数用）。
    /// 返回 `true` 不记账——画没画成由调用方 flush 后
    /// [`Self::mark_drawn`] 确认，失败则下一拍仍返回 true。
    pub fn should_draw(&mut self, signature: FrameSignature) -> bool {
        if self.last_drawn == Some(signature) {
            self.skipped = self.skipped.saturating_add(1);
            false
        } else {
            true
        }
    }

    /// 帧已成功刷上屏：记为新基线。
    pub fn mark_drawn(&mut self, signature: FrameSignature) {
        self.last_drawn = Some(signature);
        self.drawn = self.drawn.saturating_add(1);
    }

    /// 屏上内容被门控外绘制改过（阅读页/抖动帧/进度帧/
    /// 关屏再开）：基线作废，下一帧无条件重绘。
    pub fn invalidate(&mut self) {
        self.last_drawn = None;
    }

    /// 已成功上屏的门控帧数。
    pub fn drawn_count(&self) -> u64 {
        self.drawn
    }

    /// 被门控跳过的重绘次数。
    pub fn skipped_count(&self) -> u64 {
        self.skipped
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyboard::TextKey;
    use crate::wifi::{WifiNetwork, WifiSecurity};
    use alloc::string::String;
    use alloc::vec;

    fn sig_of(build: impl FnOnce(&mut SignatureBuilder)) -> FrameSignature {
        let mut builder = SignatureBuilder::new();
        build(&mut builder);
        builder.finish()
    }

    #[test]
    fn builder_is_deterministic() {
        let build = |b: &mut SignatureBuilder| {
            b.tag("home");
            b.write_bool(true);
            b.write_opt_u64(Some(87));
            b.write_str("书架");
        };
        assert_eq!(sig_of(build), sig_of(build));
    }

    #[test]
    fn field_boundaries_do_not_collide() {
        // 字符串拼接歧义
        assert_ne!(
            sig_of(|b| {
                b.write_str("ab");
                b.write_str("c");
            }),
            sig_of(|b| {
                b.write_str("a");
                b.write_str("bc");
            })
        );
        // None 与 Some("")、Some(0)
        assert_ne!(
            sig_of(|b| b.write_opt_str(None)),
            sig_of(|b| b.write_opt_str(Some("")))
        );
        assert_ne!(
            sig_of(|b| b.write_opt_u64(None)),
            sig_of(|b| b.write_opt_u64(Some(0)))
        );
        // 类型歧义：true 与 1、'a' 与 "a"
        assert_ne!(sig_of(|b| b.write_bool(true)), sig_of(|b| b.write_u64(1)));
        assert_ne!(sig_of(|b| b.write_char('a')), sig_of(|b| b.write_str("a")));
        // 字段顺序与标签
        assert_ne!(
            sig_of(|b| {
                b.write_u64(1);
                b.write_u64(2);
            }),
            sig_of(|b| {
                b.write_u64(2);
                b.write_u64(1);
            })
        );
        assert_ne!(
            sig_of(|b| {
                b.tag("shelf");
                b.write_u64(1);
            }),
            sig_of(|b| {
                b.tag("results");
                b.write_u64(1);
            })
        );
    }

    #[test]
    fn gate_first_frame_draws_then_static_skips() {
        let mut gate = RedrawGate::new();
        let frame = sig_of(|b| b.tag("home"));
        assert!(gate.should_draw(frame), "无基线首帧必须画");
        gate.mark_drawn(frame);
        for _ in 0..120 {
            assert!(!gate.should_draw(frame), "静态屏签名不变必须跳过");
        }
        assert_eq!(gate.drawn_count(), 1);
        assert_eq!(gate.skipped_count(), 120);
    }

    #[test]
    fn gate_changed_signature_draws() {
        let mut gate = RedrawGate::new();
        let before = sig_of(|b| b.write_opt_u64(Some(88)));
        let after = sig_of(|b| b.write_opt_u64(Some(87)));
        assert!(gate.should_draw(before));
        gate.mark_drawn(before);
        assert!(gate.should_draw(after), "电量变化必须重绘");
        gate.mark_drawn(after);
        assert!(!gate.should_draw(after));
        // 变回去也要画（基线是上一帧，不是见过集合）
        assert!(gate.should_draw(before));
    }

    #[test]
    fn gate_failed_flush_is_not_recorded() {
        let mut gate = RedrawGate::new();
        let frame = sig_of(|b| b.tag("shelf"));
        // should_draw 后 flush 失败、没 mark_drawn：下一拍重试
        assert!(gate.should_draw(frame));
        assert!(gate.should_draw(frame), "未记账的帧不能被跳过");
        gate.mark_drawn(frame);
        assert!(!gate.should_draw(frame));
    }

    #[test]
    fn gate_invalidate_forces_redraw() {
        let mut gate = RedrawGate::new();
        let frame = sig_of(|b| b.tag("home"));
        gate.mark_drawn(frame);
        assert!(!gate.should_draw(frame));
        // 阅读页/抖动帧等门控外绘制后回同一屏：内容相同
        // 也必须重画，因为屏上现在是别的画面。
        gate.invalidate();
        assert!(gate.should_draw(frame));
    }

    #[test]
    fn text_input_masked_password_only_length_is_visible() {
        let a = TextInput::password("abc123");
        let b = TextInput::password("xyz789");
        assert_eq!(
            sig_of(|s| s.write_text_input_visible(&a)),
            sig_of(|s| s.write_text_input_visible(&b)),
            "掩码同长密码画面逐像素相同，签名应相同"
        );
        let longer = TextInput::password("abc1234");
        assert_ne!(
            sig_of(|s| s.write_text_input_visible(&a)),
            sig_of(|s| s.write_text_input_visible(&longer))
        );
        // 显示明文后内容上屏，签名必须区分
        let mut revealed = TextInput::password("abc123");
        revealed.press(TextKey::ToggleReveal);
        assert_ne!(
            sig_of(|s| s.write_text_input_visible(&a)),
            sig_of(|s| s.write_text_input_visible(&revealed))
        );
        let mut revealed_other = TextInput::password("xyz789");
        revealed_other.press(TextKey::ToggleReveal);
        assert_ne!(
            sig_of(|s| s.write_text_input_visible(&revealed)),
            sig_of(|s| s.write_text_input_visible(&revealed_other))
        );
    }

    #[test]
    fn text_input_page_and_shift_are_visible() {
        let base = TextInput::server_address("http://192.168.1.10:18921");
        let mut shifted = base.clone();
        shifted.press(TextKey::Shift);
        assert_ne!(
            sig_of(|s| s.write_text_input_visible(&base)),
            sig_of(|s| s.write_text_input_visible(&shifted))
        );
        let mut symbols = base.clone();
        symbols.press(TextKey::ToggleSymbols);
        assert_ne!(
            sig_of(|s| s.write_text_input_visible(&base)),
            sig_of(|s| s.write_text_input_visible(&symbols))
        );
        let mut typed = base.clone();
        typed.press(TextKey::Char('x'));
        assert_ne!(
            sig_of(|s| s.write_text_input_visible(&base)),
            sig_of(|s| s.write_text_input_visible(&typed))
        );
    }

    #[test]
    fn pinyin_ime_visible_projection() {
        let empty = PinyinIme::new();
        let mut ime = PinyinIme::new();
        ime.push_letters("shi");
        assert_ne!(
            sig_of(|s| s.write_pinyin_ime_visible(&empty)),
            sig_of(|s| s.write_pinyin_ime_visible(&ime))
        );
        let page_one = sig_of(|s| s.write_pinyin_ime_visible(&ime));
        if ime.next_page() {
            assert_ne!(
                page_one,
                sig_of(|s| s.write_pinyin_ime_visible(&ime)),
                "候选翻页必须重绘"
            );
        }
        let mut other = PinyinIme::new();
        other.push_letters("zhong");
        assert_ne!(
            sig_of(|s| s.write_pinyin_ime_visible(&ime)),
            sig_of(|s| s.write_pinyin_ime_visible(&other))
        );
    }

    #[test]
    fn wifi_flow_scan_seconds_quantized_to_display() {
        let mut flow = WifiFlow::new(30, None);
        let idle = sig_of(|s| s.write_wifi_flow_visible(&flow));
        flow.start_scan();
        let scanning_0s = sig_of(|s| s.write_wifi_flow_visible(&flow));
        assert_ne!(idle, scanning_0s, "进入扫描必须重绘");
        flow.tick(400);
        assert_eq!(
            scanning_0s,
            sig_of(|s| s.write_wifi_flow_visible(&flow)),
            "已用秒数没变，画面逐像素相同"
        );
        flow.tick(700);
        assert_ne!(
            scanning_0s,
            sig_of(|s| s.write_wifi_flow_visible(&flow)),
            "已用秒数变化必须重绘"
        );
    }

    #[test]
    fn wifi_flow_results_and_notice_change_signature() {
        let mut flow = WifiFlow::new(30, None);
        flow.start_scan();
        let scanning = sig_of(|s| s.write_wifi_flow_visible(&flow));
        flow.on_scan_results(vec![WifiNetwork {
            ssid: String::from("HomeWiFi"),
            rssi_dbm: -55,
            security: WifiSecurity::Wpa2,
            channel: 6,
        }]);
        let listed = sig_of(|s| s.write_wifi_flow_visible(&flow));
        assert_ne!(scanning, listed, "扫描结果到达必须重绘");

        // 取消扫描的提示行上屏，签名必须变
        let mut flow2 = WifiFlow::new(30, None);
        flow2.start_scan();
        flow2.on_scan_results(vec![WifiNetwork {
            ssid: String::from("HomeWiFi"),
            rssi_dbm: -55,
            security: WifiSecurity::Wpa2,
            channel: 6,
        }]);
        assert_eq!(listed, sig_of(|s| s.write_wifi_flow_visible(&flow2)));
        flow2.start_scan();
        flow2.cancel_scan();
        assert_ne!(
            listed,
            sig_of(|s| s.write_wifi_flow_visible(&flow2)),
            "取消扫描提示必须重绘"
        );
    }
}
