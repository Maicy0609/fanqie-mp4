//! Text rendering for the simulator.
//!
//! Default: the real subsetted bitmap font (`assets/font/font{16,20,24}.bin`,
//! GB2312, rasterized from Noto Sans CJK SC / SIL OFL 1.1 by
//! `sim/tools/font_subset.py`), read through `reader_core::font` exactly
//! like the firmware reads it from TF — what the sim shows is what the
//! device can draw, missing glyphs included (counted, drawn as `□`).
//! Requested sizes between tiers are bilinearly scaled from the nearest
//! tier at or above the size, so layout widths stay as designed.
//!
//! `--font <path>` switches to `ab_glyph` vector rasterization of a
//! system CJK font (layout comparison); `--no-bitmap-font` forces that
//! path. If neither is available, hollow-box placeholders keep layout
//! exercisable — the fallback is reported, never silent.

use std::cell::Cell;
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
    /// Subsetted bitmap tiers (16/20/24px) + missing-glyph counter.
    Bitmap {
        tiers: Vec<(u8, Vec<u8>)>,
        source: String,
        missing: Cell<usize>,
    },
    Font {
        font: FontVec,
        source: String,
    },
    /// No CJK font available: draw a hollow box per character.
    PlaceholderBoxes,
}

impl TextRenderer {
    /// Load `explicit` vector font if given; else the bitmap subset
    /// from `bitmap_dir` (or the repo `assets/font`); else probe
    /// well-known system paths. `index` overrides the TTC face index
    /// for the explicit font. `use_bitmap=false` skips the subset.
    pub fn load(
        explicit: Option<&Path>,
        index: Option<u32>,
        bitmap_dir: Option<&Path>,
        use_bitmap: bool,
    ) -> Self {
        if explicit.is_none() && use_bitmap {
            if let Some(renderer) = Self::load_bitmap(bitmap_dir) {
                return renderer;
            }
            eprintln!("warning: bitmap font assets not found — falling back to system font");
        }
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

    fn load_bitmap(bitmap_dir: Option<&Path>) -> Option<Self> {
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(dir) = bitmap_dir {
            candidates.push(dir.to_path_buf());
        }
        if let Ok(dir) = std::env::var("FANQIE_FONT_DIR") {
            candidates.push(PathBuf::from(dir));
        }
        candidates.push(PathBuf::from("assets/font"));
        candidates.push(PathBuf::from("../assets/font"));
        if let Ok(exe) = std::env::current_exe() {
            for ancestor in exe.ancestors() {
                candidates.push(ancestor.join("assets/font"));
            }
        }
        for dir in candidates {
            let mut tiers = Vec::new();
            for px in [16u8, 20, 24] {
                if let Ok(data) = std::fs::read(dir.join(format!("font{px}.bin"))) {
                    if let Ok(font) = reader_core::BitmapFont::parse(&data) {
                        if font.px() == px && font.verify_crc().is_ok() {
                            tiers.push((px, data));
                        }
                    }
                }
            }
            if !tiers.is_empty() {
                let count = reader_core::BitmapFont::parse(&tiers[0].1)
                    .map(|f| f.glyph_count())
                    .unwrap_or(0);
                return Some(TextRenderer::Bitmap {
                    source: format!(
                        "{} ({} tiers, {count} glyphs/tier)",
                        dir.display(),
                        tiers.len()
                    ),
                    tiers,
                    missing: Cell::new(0),
                });
            }
        }
        None
    }

    /// Missing-glyph occurrences since load (bitmap renderer only).
    pub fn missing_count(&self) -> usize {
        match self {
            TextRenderer::Bitmap { missing, .. } => missing.get(),
            _ => 0,
        }
    }

    fn bitmap_tier(&self, px: f32) -> Option<reader_core::BitmapFont<'_>> {
        let TextRenderer::Bitmap { tiers, .. } = self else {
            return None;
        };
        // Nearest tier at or above the requested size (downscale is
        // cleaner than upscale); largest tier when above all of them.
        let chosen = tiers
            .iter()
            .find(|(tier_px, _)| f32::from(*tier_px) >= px)
            .or_else(|| tiers.last())?;
        reader_core::BitmapFont::parse(&chosen.1).ok()
    }

    pub fn describe(&self) -> String {
        match self {
            TextRenderer::Bitmap { source, .. } => {
                format!("font: bitmap subset {source}")
            }
            TextRenderer::Font { source, .. } => format!("font: {source}"),
            TextRenderer::PlaceholderBoxes => {
                "font: NONE (placeholder boxes; pass --font <path> to fix)".to_string()
            }
        }
    }

    /// Advance width of `ch` at `px` size. CJK glyphs are full-width;
    /// the placeholder fallback assumes full-width for non-ASCII.
    pub fn advance(&self, ch: char, px: f32) -> f32 {
        if let Some(font) = self.bitmap_tier(px) {
            return font.advance(ch) as f32 * px / f32::from(font.px());
        }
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
            TextRenderer::Bitmap { .. } => px, // handled above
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
            // Bitmap path resolves glyph+advance in one index search
            // (and one tier parse); other paths measure then draw.
            if !ch.is_whitespace() && self.bitmap_tier(px).is_some() {
                pen += self.draw_bitmap_glyph(fb, ch, pen, baseline_y, px, color);
                continue;
            }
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
                    TextRenderer::Bitmap { .. } => {}
                }
            }
            pen += adv;
        }
        pen
    }
}

impl TextRenderer {
    /// Blit one bitmap glyph, bilinearly scaled from its tier cell to
    /// the requested `px` cell; returns the advance width. Cell top
    /// = baseline - 0.82*px, the same baseline fraction the subset
    /// tool rasterized with. Identity scale (px == tier, reading
    /// sizes) unpacks rows as integers instead of bilinear float
    /// sampling, mirroring the firmware path.
    fn draw_bitmap_glyph(
        &self,
        fb: &mut Framebuffer,
        ch: char,
        pen: f32,
        baseline_y: f32,
        px: f32,
        color: Color,
    ) -> f32 {
        let TextRenderer::Bitmap { missing, .. } = self else {
            return px;
        };
        let Some(font) = self.bitmap_tier(px) else {
            return px;
        };
        let mut counter = reader_core::MissingGlyphCounter {
            missing_count: missing.get(),
        };
        let (glyph, advance_units) = font.resolve_with_advance(ch, &mut counter);
        missing.set(counter.missing_count);
        let advance = advance_units as f32 * px / f32::from(font.px());
        let Some(glyph) = glyph else {
            draw_fallback_box(fb, pen, baseline_y, px, px, color);
            return advance;
        };
        let tier = f32::from(font.px());
        let top = baseline_y - px * 0.82;
        if px == tier {
            let mut row = [0u8; 64];
            let max_level = f32::from(glyph.max_level());
            for dy in 0..font.px() {
                glyph.unpack_row(dy, &mut row);
                for dx in 0..font.px() {
                    let level = row[usize::from(dx)];
                    if level > 0 {
                        fb.blend(
                            pen as i32 + i32::from(dx),
                            top as i32 + i32::from(dy),
                            color,
                            f32::from(level) / max_level,
                        );
                    }
                }
            }
            return advance;
        }
        let dest = px.ceil() as i32;
        let max_level = f32::from(glyph.max_level());
        for dy in 0..dest {
            let sy = (dy as f32 + 0.5) / px * tier - 0.5;
            for dx in 0..dest {
                let sx = (dx as f32 + 0.5) / px * tier - 0.5;
                let level = bilinear(&glyph, sx, sy);
                if level > 0.0 {
                    fb.blend(
                        pen as i32 + dx,
                        top as i32 + dy,
                        color,
                        (level / max_level).clamp(0.0, 1.0),
                    );
                }
            }
        }
        advance
    }
}

/// Bilinear sample of a glyph cell at fractional source coordinates.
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
