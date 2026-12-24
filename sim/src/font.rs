//! Text rendering for the simulator.
//!
//! Uses `ab_glyph` (pure Rust) to rasterize a system CJK font. If no usable
//! font is found, falls back to hollow-box placeholder glyphs so layout and
//! pagination can still be exercised — the fallback is reported to the user,
//! never silent.
//!
//! Note: this is simulator-only. The firmware will use a subsetted bitmap
//! font (see docs/font-subset.md); glyph metrics here only need to be close
//! enough to validate layout.

use std::path::{Path, PathBuf};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};

use crate::fb::{Color, Framebuffer};

/// Candidate system font locations, in preference order. The Noto CJK TTC
/// collection order is JP/KR/SC/TC/HK, so SC is index 2.
const CANDIDATES: &[(&str, u32)] = &[
    ("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 2),
    ("/usr/share/fonts/opentype/noto/NotoSerifCJK-Regular.ttc", 2),
    ("/usr/share/fonts/truetype/noto/NotoSansCJK-Regular.ttc", 2),
    ("/usr/share/fonts/truetype/wqy/wqy-microhei.ttc", 0),
    ("/usr/share/fonts/truetype/wqy/wqy-zenhei.ttc", 0),
    ("/System/Library/Fonts/PingFang.ttc", 0),
    ("C:\\Windows\\Fonts\\msyh.ttc", 0),
];

pub enum TextRenderer {
    Font {
        font: FontVec,
        source: String,
    },
    /// No CJK font available: draw a hollow box per character.
    PlaceholderBoxes,
}

impl TextRenderer {
    /// Load `explicit` font if given, else probe well-known system paths.
    /// `index` overrides the TTC face index for the explicit font.
    pub fn load(explicit: Option<&Path>, index: Option<u32>) -> Self {
        if let Some(path) = explicit {
            match load_face(path, index.unwrap_or(0)) {
                Some(font) => {
                    return TextRenderer::Font {
                        font,
                        source: format!("{} (index {})", path.display(), index.unwrap_or(0)),
                    }
                }
                None => {
                    eprintln!(
                        "warning: could not load font {} — falling back to placeholder boxes",
                        path.display()
                    );
                    return TextRenderer::PlaceholderBoxes;
                }
            }
        }
        for (path, idx) in CANDIDATES {
            let p = PathBuf::from(path);
            if let Some(font) = load_face(&p, *idx) {
                // Sanity: the face must actually contain a common hanzi,
                // otherwise it is the wrong face of the collection.
                if font.glyph_id('汉').0 != 0 {
                    return TextRenderer::Font {
                        font,
                        source: format!("{path} (index {idx})"),
                    };
                }
            }
        }
        eprintln!("warning: no system CJK font found — falling back to placeholder boxes");
        TextRenderer::PlaceholderBoxes
    }

    pub fn describe(&self) -> String {
        match self {
            TextRenderer::Font { source, .. } => format!("font: {source}"),
            TextRenderer::PlaceholderBoxes => {
                "font: NONE (placeholder boxes; pass --font <path> to fix)".to_string()
            }
        }
    }

    /// Advance width of `ch` at `px` size. CJK glyphs are full-width;
    /// the placeholder fallback assumes full-width for non-ASCII.
    pub fn advance(&self, ch: char, px: f32) -> f32 {
        match self {
            TextRenderer::Font { font, .. } => {
                let scaled = font.as_scaled(PxScale::from(px));
                let id = scaled.glyph_id(ch);
                if id.0 == 0 {
                    // Missing glyph: reserve the fallback box (□)
                    // width — full-width for CJK, half-width for ASCII —
                    // so layout stays stable (docs/ui.md 缺字回退).
                    if ch.is_ascii() {
                        px * 0.55
                    } else {
                        px
                    }
                } else {
                    scaled.h_advance(id)
                }
            }
            TextRenderer::PlaceholderBoxes => {
                if ch.is_ascii() {
                    px * 0.55
                } else {
                    px
                }
            }
        }
    }

    pub fn text_width(&self, text: &str, px: f32) -> f32 {
        text.chars().map(|c| self.advance(c, px)).sum()
    }

    /// Draw `text` with its baseline at `baseline_y`, starting at `x`.
    /// Returns the x position just past the last glyph.
    pub fn draw_text(
        &self,
        fb: &mut Framebuffer,
        text: &str,
        x: f32,
        baseline_y: f32,
        px: f32,
        color: Color,
    ) -> f32 {
        let mut pen = x;
        for ch in text.chars() {
            let adv = self.advance(ch, px);
            if !ch.is_whitespace() {
                match self {
                    TextRenderer::Font { font, .. } if font.glyph_id(ch).0 == 0 => {
                        // Missing glyph fallback: hollow box (□),
                        // never the font's .notdef and never blank.
                        draw_fallback_box(fb, pen, baseline_y, adv, px, color);
                    }
                    TextRenderer::Font { font, .. } => {
                        let glyph = font.glyph_id(ch).with_scale_and_position(
                            PxScale::from(px),
                            ab_glyph::point(pen, baseline_y),
                        );
                        if let Some(outlined) = font.outline_glyph(glyph) {
                            let bounds = outlined.px_bounds();
                            outlined.draw(|gx, gy, coverage| {
                                fb.blend(
                                    bounds.min.x as i32 + gx as i32,
                                    bounds.min.y as i32 + gy as i32,
                                    color,
                                    coverage,
                                );
                            });
                        }
                    }
                    TextRenderer::PlaceholderBoxes => {
                        draw_fallback_box(fb, pen, baseline_y, adv, px, color);
                    }
                }
            }
            pen += adv;
        }
        pen
    }
}

fn load_face(path: &Path, index: u32) -> Option<FontVec> {
    let data = std::fs::read(path).ok()?;
    FontVec::try_from_vec_and_index(data, index).ok()
}

/// Hollow box roughly one em square sitting on the baseline: the
/// missing-glyph fallback (□) and the no-font placeholder glyph.
fn draw_fallback_box(
    fb: &mut Framebuffer,
    pen: f32,
    baseline_y: f32,
    adv: f32,
    px: f32,
    color: Color,
) {
    let w = (adv.max(4.0) as i32 - 2).max(2);
    let h = (px as i32 - 2).max(2);
    fb.stroke_rect(pen as i32 + 1, baseline_y as i32 - h, w, h + 1, color);
}
