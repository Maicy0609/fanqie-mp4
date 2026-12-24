//! Minimal RGB framebuffer matching the JC3248W535C panel: 320x480.
//!
//! Pixels are stored as `0x00RRGGBB` in a `u32`, which is both what minifb
//! expects for its window buffer and easy to dump to PNG.

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 480;

pub type Color = u32;

pub const fn rgb(r: u8, g: u8, b: u8) -> Color {
    ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

/// Palette fixed by the UI spec (docs/ui.md, docs/ui-preview.html):
/// warm paper background #f7f3ea, near-black ink, terracotta accent.
pub const PAPER: Color = rgb(0xF7, 0xF3, 0xEA);
pub const INK: Color = rgb(0x1C, 0x1A, 0x17);
pub const MUTED: Color = rgb(0x8A, 0x83, 0x74);
pub const ACCENT: Color = rgb(0xB5, 0x4A, 0x32);
pub const RULE: Color = rgb(0xDD, 0xD5, 0xC2);
/// Card / key surface, slightly lighter than the paper background.
pub const SURFACE: Color = rgb(0xFF, 0xFD, 0xF7);
/// Bottom-nav / function-key background.
pub const NAV_BG: Color = rgb(0xEF, 0xE8, 0xD8);
/// Border for keys and input boxes.
pub const BORDER: Color = rgb(0xD8, 0xCF, 0xBA);
/// Current-chapter row highlight (accent tint, pre-blended over PAPER).
pub const HIGHLIGHT: Color = rgb(0xF1, 0xE3, 0xD5);

pub struct Framebuffer {
    pub pixels: Vec<Color>,
}

impl Framebuffer {
    pub fn new(fill: Color) -> Self {
        Self {
            pixels: vec![fill; WIDTH * HEIGHT],
        }
    }

    pub fn clear(&mut self, fill: Color) {
        self.pixels.fill(fill);
    }

    /// Alpha-blend `color` over the pixel at (x, y); `alpha` in 0.0..=1.0.
    /// Out-of-bounds writes are ignored (glyph rasterizers rely on this).
    pub fn blend(&mut self, x: i32, y: i32, color: Color, alpha: f32) {
        if x < 0 || y < 0 || x >= WIDTH as i32 || y >= HEIGHT as i32 {
            return;
        }
        let idx = y as usize * WIDTH + x as usize;
        if alpha >= 1.0 {
            self.pixels[idx] = color;
            return;
        }
        if alpha <= 0.0 {
            return;
        }
        let bg = self.pixels[idx];
        let mix = |shift: u32| -> u32 {
            let f = ((color >> shift) & 0xFF) as f32;
            let b = ((bg >> shift) & 0xFF) as f32;
            (f * alpha + b * (1.0 - alpha)).round() as u32
        };
        self.pixels[idx] = (mix(16) << 16) | (mix(8) << 8) | mix(0);
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        for yy in y..y + h {
            for xx in x..x + w {
                self.blend(xx, yy, color, 1.0);
            }
        }
    }

    pub fn hline(&mut self, x: i32, y: i32, w: i32, color: Color) {
        self.fill_rect(x, y, w, 1, color);
    }

    pub fn vline(&mut self, x: i32, y: i32, h: i32, color: Color) {
        self.fill_rect(x, y, 1, h, color);
    }

    /// 1px rectangle outline (keys, input box, missing-glyph box).
    pub fn stroke_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Color) {
        if w <= 0 || h <= 0 {
            return;
        }
        self.hline(x, y, w, color);
        self.hline(x, y + h - 1, w, color);
        self.vline(x, y, h, color);
        self.vline(x + w - 1, y, h, color);
    }
}
