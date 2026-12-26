//! Theme tokens: light （米白） / dark （深色） palettes, single source
//! of truth for firmware (RGB565) and sim (RGB888) drawing.
//!
//! Every screen must take colors from [`Theme`] — no per-screen
//! hard-coded colors, or dark mode will leak light patches.
//! Values are `0x00RRGGBB`; firmware converts via [`Theme::rgb565`]
//! (or the `*_565` accessors), sim uses them directly.
//!
//! Dark palette keeps the warm paper character (warm near-black
//! background, cream ink, terracotta accent brightened for contrast)
//! instead of a cold blue-grey, so night reading matches the light
//! theme's identity. Ink-on-bg and muted-on-bg contrast are covered
//! by tests below.

/// One palette. All fields `0x00RRGGBB`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Theme {
    /// Page background.
    pub bg: u32,
    /// Card / row / key surface, one step off `bg`.
    pub surface: u32,
    /// Primary text.
    pub ink: u32,
    /// Secondary text (hints, values, placeholders).
    pub muted: u32,
    /// Borders / separators / key outlines.
    pub border: u32,
    /// Accent (primary button, selection, emphasis text).
    pub accent: u32,
    /// Text/icon color on top of `accent` only — never on `ink`
    /// (dark theme: both are cream, contrast ~1.17:1).
    pub on_accent: u32,
    /// Highlight wash (connected row, in-shelf row, active key).
    pub highlight: u32,
    /// Bottom-nav / function-key background.
    pub nav_bg: u32,
}

/// Light theme: warm paper #f7f3ea, near-black ink, terracotta
/// accent (docs/ui.md palette, unchanged from the original UI).
pub const LIGHT: Theme = Theme {
    bg: 0xF7F3EA,
    surface: 0xFFFDF7,
    ink: 0x1C1A17,
    muted: 0x8A8374,
    border: 0xD8CFBA,
    accent: 0xB54A32,
    on_accent: 0xFFFDF7,
    highlight: 0xF1E3D5,
    nav_bg: 0xEFE8D8,
};

/// Dark theme: warm near-black, cream ink, brightened terracotta.
pub const DARK: Theme = Theme {
    bg: 0x171512,
    surface: 0x26221C,
    ink: 0xEDE6D6,
    muted: 0xB0A691,
    border: 0x554C3D,
    accent: 0xCD6845,
    on_accent: 0xFFF7ED,
    highlight: 0x3D2F23,
    nav_bg: 0x201D18,
};

impl Theme {
    /// Palette for the persisted dark-mode flag (default light).
    pub const fn from_dark_mode(dark_mode: bool) -> Self {
        if dark_mode {
            DARK
        } else {
            LIGHT
        }
    }

    /// Convert `0x00RRGGBB` to RGB565 for the panel.
    pub const fn rgb565(color: u32) -> u16 {
        let r = ((color >> 16) & 0xFF) as u16;
        let g = ((color >> 8) & 0xFF) as u16;
        let b = (color & 0xFF) as u16;
        ((r >> 3) << 11) | ((g >> 2) << 5) | (b >> 3)
    }

    pub const fn bg565(&self) -> u16 {
        Self::rgb565(self.bg)
    }
    pub const fn surface565(&self) -> u16 {
        Self::rgb565(self.surface)
    }
    pub const fn ink565(&self) -> u16 {
        Self::rgb565(self.ink)
    }
    pub const fn muted565(&self) -> u16 {
        Self::rgb565(self.muted)
    }
    pub const fn border565(&self) -> u16 {
        Self::rgb565(self.border)
    }
    pub const fn accent565(&self) -> u16 {
        Self::rgb565(self.accent)
    }
    pub const fn on_accent565(&self) -> u16 {
        Self::rgb565(self.on_accent)
    }
    pub const fn highlight565(&self) -> u16 {
        Self::rgb565(self.highlight)
    }
    pub const fn nav_bg565(&self) -> u16 {
        Self::rgb565(self.nav_bg)
    }

    /// Notice/failure banner background: the page inverted
    /// (`ink` wash). Pair with [`Theme::banner_fg`] only.
    pub const fn banner_bg(&self) -> u32 {
        self.ink
    }

    /// Text on [`Theme::banner_bg`]: the page `bg`, so the
    /// pairing is ink-on-bg contrast (>= 7:1, test-guarded)
    /// in both themes. `on_accent` here was cream-on-cream
    /// in dark mode (1.17:1, unreadable).
    pub const fn banner_fg(&self) -> u32 {
        self.bg
    }

    pub const fn banner_bg565(&self) -> u16 {
        Self::rgb565(self.banner_bg())
    }

    pub const fn banner_fg565(&self) -> u16 {
        Self::rgb565(self.banner_fg())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Relative luminance (sRGB, WCAG formula), host-test only.
    fn luminance(color: u32) -> f64 {
        fn channel(v: u32) -> f64 {
            let v = v as f64 / 255.0;
            if v <= 0.03928 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        }
        0.2126 * channel((color >> 16) & 0xFF)
            + 0.7152 * channel((color >> 8) & 0xFF)
            + 0.0722 * channel(color & 0xFF)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let (hi, lo) = {
            let (x, y) = (luminance(a), luminance(b));
            if x >= y {
                (x, y)
            } else {
                (y, x)
            }
        };
        (hi + 0.05) / (lo + 0.05)
    }

    #[test]
    fn both_themes_have_readable_text_contrast() {
        for theme in [LIGHT, DARK] {
            assert!(contrast(theme.ink, theme.bg) >= 7.0, "ink on bg");
            assert!(contrast(theme.ink, theme.surface) >= 7.0, "ink on surface");
            assert!(contrast(theme.muted, theme.bg) >= 3.2, "muted on bg");
            assert!(
                contrast(theme.on_accent, theme.accent) >= 3.0,
                "on_accent on accent"
            );
            // Notice/failure banners: must stay readable in
            // both themes (dark cream-on-cream regression).
            assert!(
                contrast(theme.banner_fg(), theme.banner_bg()) >= 7.0,
                "banner fg on banner bg: {}",
                contrast(theme.banner_fg(), theme.banner_bg())
            );
            // Borders/keys must stay visible against bg and surface.
            assert!(contrast(theme.border, theme.bg) >= 1.3, "border on bg");
            assert!(contrast(theme.surface, theme.bg) >= 1.05, "surface vs bg");
        }
    }

    #[test]
    fn dark_is_actually_dark_and_light_is_light() {
        assert!(luminance(DARK.bg) < 0.02);
        assert!(luminance(LIGHT.bg) > 0.8);
        assert_eq!(Theme::from_dark_mode(false), LIGHT);
        assert_eq!(Theme::from_dark_mode(true), DARK);
    }

    #[test]
    fn rgb565_conversion() {
        assert_eq!(Theme::rgb565(0xFFFFFF), 0xFFFF);
        assert_eq!(Theme::rgb565(0x000000), 0x0000);
        assert_eq!(Theme::rgb565(0xFF0000), 0xF800);
        assert_eq!(LIGHT.bg565(), Theme::rgb565(LIGHT.bg));
    }
}
