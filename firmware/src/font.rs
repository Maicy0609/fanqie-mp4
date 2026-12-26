//! 字库接入：TF 卡完整三档为主、Flash 内置 16px 最小字库兜底
//! （docs/font-subset.md「TF 卡为主、Flash 兜底」）。
//!
//! - TF：`/sdcard/font/font{16,20,24}.bin`（4bpp 灰度，GB2312
//!   一级+二级+标点+ASCII+全角，共 7552 字），开机时整文件读入
//!   PSRAM（`CONFIG_SPIRAM_USE_MALLOC` + 16KB 阈值，大块分配走
//!   PSRAM），解析 + CRC 校验通过才用；文件缺失/损坏只打日志，
//!   降级到兜底字库，不阻塞开机（无卡也要能看界面）。
//! - 兜底：`firmware/assets/font16-1bpp.bin`（同字集 16px/1bpp，
//!   约 325KB）`include_bytes!` 进 app 分区。无 TF 时界面文字
//!   全部靠它，缺字画 □ 并计数（`missing`），不静默吞字。
//! - 字形数据由 `sim/tools/font_subset.py` 从 Noto Sans CJK SC
//!   （SIL OFL 1.1）栅格化，许可证文本在 `assets/font/` 与
//!   `firmware/assets/` 的 `LICENSE-OFL.txt`，随字库一起分发。
//!
//! 请求字号在档位之间时从不小于它的档位双线性缩放（与 sim 同
//! 口径），保证布局宽度不随字库来源漂移。例外是阅读正文
//! 字号档位（16/20/24）：20/24 档缺 TF 字库时不放大 16px
//! 冒充大字，而是回退 16px 显示+分页并上屏提示、档位保留
//! （reader-core `FontSize::effective_px` /
//! `reading_layout_for_tier`），界面小字缩放不受影响。

use reader_core::{BitmapFont, MissingGlyphCounter};

use crate::display::FrameBuffer;

/// 内置兜底字库（16px/1bpp/7552 字）。编译期嵌入，解析失败是
/// 构建期资产错误，开机日志会报（见 `Fonts::load`）。
static FALLBACK_FONT16: &[u8] = include_bytes!("../assets/font16-1bpp.bin");

/// TF 字库目录：把仓库 `assets/font/` 拷到卡上 `font/` 即可。
const TF_FONT_DIR: &str = "/sdcard/font";

pub struct Fonts {
    /// TF 上成功加载的档位 (px, 已解析字库)，按 px 升序。
    /// blob 在 load 时 Box::leak 成 'static（字库本就驻留到关机），
    /// BitmapFont 只解析一次缓存——此前 pick() 每次测宽/画字都
    /// 重跑 parse 的 7552 条索引有序校验，一帧几十次纯浪费。
    tf_tiers: Vec<(u8, BitmapFont<'static>)>,
    /// 内置兜底字库解析缓存（同理只解析一次）。
    fallback: BitmapFont<'static>,
    /// 缺字计数（画 □ 的次数），日志/设置页上报用。
    pub missing: MissingGlyphCounter,
}

impl Fonts {
    /// 加载字库：先验兜底，再逐档尝试 TF。TF 未挂载时读文件
    /// 自然失败，统一降级兜底，不需要调用方传挂载状态。
    pub fn load() -> Self {
        match BitmapFont::parse(FALLBACK_FONT16) {
            Ok(font) => log::info!(
                "font: built-in fallback {}px/{}bpp, {} glyphs ({} bytes)",
                font.px(),
                font.bpp(),
                font.glyph_count(),
                FALLBACK_FONT16.len()
            ),
            Err(e) => log::error!("font: built-in fallback blob invalid: {e:?}"),
        }
        let fallback =
            BitmapFont::parse(FALLBACK_FONT16).expect("built-in fallback font validated at load");
        let mut tf_tiers = Vec::new();
        for px in [16u8, 20, 24] {
            let path = format!("{TF_FONT_DIR}/font{px}.bin");
            match std::fs::read(&path) {
                Ok(data) => match BitmapFont::parse(&data) {
                    Ok(font) if font.px() == px => match font.verify_crc() {
                        Ok(()) => {
                            log::info!(
                                "font: TF {path} {}px/{}bpp, {} glyphs ({} bytes)",
                                font.px(),
                                font.bpp(),
                                font.glyph_count(),
                                data.len()
                            );
                            // 泄漏 blob 换 'static 借用，解析结果缓存复用。
                            let leaked: &'static [u8] = Box::leak(data.into_boxed_slice());
                            let parsed =
                                BitmapFont::parse(leaked).expect("TF font blob validated at load");
                            tf_tiers.push((px, parsed));
                        }
                        Err(e) => {
                            log::warn!("font: TF {path} CRC check failed: {e:?}, ignoring")
                        }
                    },
                    Ok(font) => log::warn!(
                        "font: TF {path} px mismatch ({} != {px}), ignoring",
                        font.px()
                    ),
                    Err(e) => log::warn!("font: TF {path} parse failed: {e:?}, ignoring"),
                },
                Err(e) => log::info!("font: TF {path} not loaded ({e}), using fallback"),
            }
        }
        Self {
            tf_tiers,
            fallback,
            missing: MissingGlyphCounter::new(),
        }
    }

    /// TF 三档是否齐全（设置页/日志显示字库状态用）。
    pub fn tf_tier_count(&self) -> usize {
        self.tf_tiers.len()
    }

    /// 某档 TF 字库是否已成功加载（解析+CRC 通过）。
    /// 阅读字号降级判定用：20/24 档无此档字库即回退
    /// 16px 显示（见模块头）。
    pub fn has_tf_tier(&self, px: u16) -> bool {
        self.tf_tiers
            .iter()
            .any(|(tier_px, _)| u16::from(*tier_px) == px)
    }

    /// 选档：不小于请求字号的最小 TF 档；没有则最大 TF 档；
    /// TF 全无则内置 16px 兜底。
    fn pick(&self, px: u8) -> BitmapFont<'static> {
        self.tf_tiers
            .iter()
            .find(|(tier_px, _)| *tier_px >= px)
            .or_else(|| self.tf_tiers.last())
            .map_or(self.fallback, |(_, font)| *font)
    }

    /// 文本在请求字号下的像素宽（缺字按 □ 宽计，与绘制一致）。
    pub fn text_width(&self, text: &str, px: u8) -> i32 {
        let font = self.pick(px);
        (font.text_width(text) as f32 * f32::from(px) / f32::from(font.px())).round() as i32
    }

    /// 画一行文本，基线在 `baseline_y`，返回末尾 x。缺字画 □
    /// 并计数；缩放口径与 sim 一致（基线在字格 0.82 处）。
    pub fn draw_text(
        &mut self,
        fb: &mut FrameBuffer,
        text: &str,
        x: i32,
        baseline_y: i32,
        px: u8,
        color: u16,
    ) -> i32 {
        // font 借用了 self 的字库数据，缺字计数先取出本地累加，
        // 画完再合并回去，避免与 font 的不可变借用冲突。
        let mut missing = core::mem::take(&mut self.missing);
        let font = self.pick(px);
        let tier = f32::from(font.px());
        let scale = f32::from(px) / tier;
        // 请求字号 == 档位字号（阅读正文 16/20/24 常态）时恒等
        // 缩放：整数行解包直拷，逐像素 alpha 与双线性浮点路径
        // 逐字节一致（reader-core 等价测试 + perf-bench 整页
        // 帧缓冲断言），省掉每像素 4 次 pixel() + 浮点混合
        // （16px 整页约 40 万次）。
        let identity = px == font.px();
        let mut row = [0u8; 64];
        let mut pen = x as f32;
        for ch in text.chars() {
            // advance+resolve 合并一次二分（空白不计数、只测宽，
            // 与原行为一致）。
            let (glyph, advance_units) = if ch.is_whitespace() {
                (None, font.advance(ch))
            } else {
                font.resolve_with_advance(ch, &mut missing)
            };
            let advance = advance_units as f32 * scale;
            if !ch.is_whitespace() {
                match glyph {
                    Some(glyph) if identity => {
                        let top = (baseline_y as f32 - f32::from(px) * 0.82) as i32;
                        for dy in 0..px {
                            glyph.unpack_row(dy, &mut row);
                            for dx in 0..px {
                                let alpha = glyph.alpha(row[usize::from(dx)]);
                                if alpha > 0 {
                                    fb.blend_pixel(
                                        pen as i32 + i32::from(dx),
                                        top + i32::from(dy),
                                        color,
                                        alpha,
                                    );
                                }
                            }
                        }
                    }
                    Some(glyph) => {
                        let top = baseline_y as f32 - f32::from(px) * 0.82;
                        let dest = i32::from(px);
                        let max_level = f32::from(glyph.max_level());
                        for dy in 0..dest {
                            let sy = (dy as f32 + 0.5) / f32::from(px) * tier - 0.5;
                            for dx in 0..dest {
                                let sx = (dx as f32 + 0.5) / f32::from(px) * tier - 0.5;
                                let level = bilinear(&glyph, sx, sy) / max_level;
                                if level > 0.0 {
                                    fb.blend_pixel(
                                        pen as i32 + dx,
                                        top as i32 + dy,
                                        color,
                                        (level.clamp(0.0, 1.0) * 255.0) as u16,
                                    );
                                }
                            }
                        }
                    }
                    None => {
                        // 连 □ 都没有（兜底字库损坏时）：画空心框，
                        // 绝不静默留白。
                        let w = (advance as i32 - 2).max(2);
                        let h = (i32::from(px) - 2).max(2);
                        fb.stroke_rect(pen as i32 + 1, baseline_y - h, w, h + 1, color);
                    }
                }
            }
            pen += advance;
        }
        self.missing.missing_count += missing.missing_count;
        pen.round() as i32
    }
}

/// 双线性采样字格（与 sim 同实现口径）。
fn bilinear(glyph: &reader_core::Glyph<'_>, sx: f32, sy: f32) -> f32 {
    let x0 = sx.floor() as i32;
    let y0 = sy.floor() as i32;
    let fx = sx - x0 as f32;
    let fy = sy - y0 as f32;
    let sample = |x: i32, y: i32| -> f32 {
        if x < 0 || y < 0 || x >= i32::from(glyph.px) || y >= i32::from(glyph.px) {
            0.0
        } else {
            f32::from(glyph.pixel(x as u8, y as u8))
        }
    };
    sample(x0, y0) * (1.0 - fx) * (1.0 - fy)
        + sample(x0 + 1, y0) * fx * (1.0 - fy)
        + sample(x0, y0 + 1) * (1.0 - fx) * fy
        + sample(x0 + 1, y0 + 1) * fx * fy
}
