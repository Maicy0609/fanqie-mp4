//! Minimal RGB framebuffer matching the JC3248W535C panel: 320x480.
//!
//! Pixels are stored as `0x00RRGGBB` in a `u32`, which is both what minifb
//! expects for its window buffer and easy to dump to PNG.

pub const WIDTH: usize = 320;
pub const HEIGHT: usize = 480;

pub type Color = u32;

/// Palette tokens live in reader-core theme (light/dark single
/// source of truth, shared with firmware). These aliases are the
/// light values for tests/defaults; drawing code must use
/// `fb.theme.*` so dark mode applies everywhere.
pub const PAPER: Color = reader_core::theme::LIGHT.bg;

pub struct Framebuffer {
    pub pixels: Vec<Color>,
    /// Current theme (light default; `--dark` in sim main).
    pub theme: reader_core::Theme,
}

impl Framebuffer {
    pub fn new(fill: Color) -> Self {
        Self {
            pixels: vec![fill; WIDTH * HEIGHT],
            theme: reader_core::theme::LIGHT,
        }
    }

    pub fn set_dark_mode(&mut self, dark_mode: bool) {
        self.theme = reader_core::Theme::from_dark_mode(dark_mode);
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

    /// Rounded fill (Material You); coverage shared with firmware
    /// via reader_core::shape so corners match pixel-for-pixel.
    pub fn fill_rounded_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: i32, color: Color) {
        for yy in 0..h {
            for xx in 0..w {
                let a = reader_core::shape::rounded_fill_alpha(xx, yy, w, h, radius);
                if a > 0 {
                    self.blend(x + xx, y + yy, color, f32::from(a) / 255.0);
                }
            }
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        radius: i32,
        color: Color,
    ) {
        for yy in 0..h {
            for xx in 0..w {
                let a = reader_core::shape::rounded_stroke_alpha(xx, yy, w, h, radius);
                if a > 0 {
                    self.blend(x + xx, y + yy, color, f32::from(a) / 255.0);
                }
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
